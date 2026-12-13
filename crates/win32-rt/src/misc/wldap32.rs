//! wldap32.dll: pure-Rust RFC 4511 BER/ASN.1 LDAPv3 client over `TcpStream`.
//! Imported by ordinal (preserving the Windows `wldap32.dll` ordinal table)
//! and honoring `PORT_OFFLINE=1`.

// Local utility bindings and resource strings adapted from Wine 12.0-rc2
// dlls/wldap32/{error.c,wldap32.rc,misc.c,value.c,dn.c,ber.c,control.c,winldap_private.h}.
// Copyright 2005 Hans Leidekker. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use crate::types::*;
use crate::va::win64_varargs_thunk;
use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::ptr;
use std::time::Duration;

mod ber;
mod dn;

// The unsuffixed Wine exports and their A forms occupy distinct ordinals
// but share one implementation address, including the legacy low slots.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "ldap_err2string",
        ptr: crate::Ptr(ldap_err2stringA as *const ()),
    },
    crate::Export {
        name: "ldap_get_dn",
        ptr: crate::Ptr(ldap_get_dnA as *const ()),
    },
    crate::Export {
        name: "ldap_dn2ufn",
        ptr: crate::Ptr(ldap_dn2ufnA as *const ()),
    },
    crate::Export {
        name: "ldap_first_attribute",
        ptr: crate::Ptr(ldap_first_attributeA as *const ()),
    },
    crate::Export {
        name: "ldap_next_attribute",
        ptr: crate::Ptr(ldap_next_attributeA as *const ()),
    },
    crate::Export {
        name: "ldap_get_values_len",
        ptr: crate::Ptr(ldap_get_values_lenA as *const ()),
    },
    crate::Export {
        name: "ldap_count_values",
        ptr: crate::Ptr(ldap_count_valuesA as *const ()),
    },
    crate::Export {
        name: "ldap_value_free",
        ptr: crate::Ptr(ldap_value_freeA as *const ()),
    },
    crate::Export {
        name: "ldap_explode_dn",
        ptr: crate::Ptr(ldap_explode_dnA as *const ()),
    },
    crate::Export {
        name: "ldap_search_s",
        ptr: crate::Ptr(ldap_search_sA as *const ()),
    },
    crate::Export {
        name: "ldap_simple_bind_s",
        ptr: crate::Ptr(ldap_simple_bind_sA as *const ()),
    },
    crate::Export {
        name: "ldap_control_free",
        ptr: crate::Ptr(ldap_control_freeA as *const ()),
    },
    crate::Export {
        name: "ldap_controls_free",
        ptr: crate::Ptr(ldap_controls_freeA as *const ()),
    },
    crate::Export {
        name: "ldap_free_controls",
        ptr: crate::Ptr(ldap_free_controlsA as *const ()),
    },
    crate::Export {
        name: "ldap_init",
        ptr: crate::Ptr(ldap_initA as *const ()),
    },
    crate::Export {
        name: "ldap_escape_filter_element",
        ptr: crate::Ptr(ldap_escape_filter_elementA as *const ()),
    },
    crate::Export {
        name: "ldap_memfree",
        ptr: crate::Ptr(ldap_memfreeA as *const ()),
    },
    crate::Export {
        name: "ldap_set_option",
        ptr: crate::Ptr(ldap_set_optionA as *const ()),
    },
    crate::Export {
        name: "ldap_ufn2dn",
        ptr: crate::Ptr(ldap_ufn2dnA as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (16, "LdapGetLastError"),
    (18, "LdapMapErrorToWin32"),
    (22, "ldap_err2string"),
    (26, "ldap_first_entry"),
    (27, "ldap_next_entry"),
    (29, "LdapUTF8ToUnicode"),
    (30, "ldap_get_dn"),
    (31, "ldap_dn2ufn"),
    (32, "ldap_first_attribute"),
    (33, "ldap_next_attribute"),
    (35, "ldap_get_values_len"),
    (37, "ldap_count_values"),
    (38, "ldap_value_free"),
    (39, "ldap_explode_dn"),
    (41, "ldap_msgfree"),
    (46, "ldap_unbind_s"),
    (50, "ldap_search_s"),
    (53, "LdapUnicodeToUTF8"),
    (54, "ber_bvfree"),
    (60, "ldap_simple_bind_s"),
    (77, "ldap_count_values_len"),
    (79, "ldap_value_free_len"),
    (89, "ldap_control_free"),
    (90, "ldap_control_freeA"),
    (91, "ldap_control_freeW"),
    (92, "ldap_controls_free"),
    (93, "ldap_controls_freeA"),
    (94, "ldap_controls_freeW"),
    (96, "ldap_count_valuesA"),
    (97, "ldap_count_valuesW"),
    (114, "ldap_dn2ufnW"),
    (117, "ldap_err2stringA"),
    (118, "ldap_err2stringW"),
    (119, "ldap_escape_filter_elementA"),
    (120, "ldap_escape_filter_elementW"),
    (121, "ldap_explode_dnA"),
    (122, "ldap_explode_dnW"),
    (126, "ldap_first_attributeA"),
    (129, "ldap_free_controls"),
    (130, "ldap_free_controlsA"),
    (131, "ldap_free_controlsW"),
    (132, "ldap_get_dnA"),
    (141, "ldap_get_values_lenA"),
    (143, "ldap_init"),
    (144, "ldap_initA"),
    (146, "ldap_memfreeA"),
    (147, "ldap_memfreeW"),
    (166, "ldap_next_attributeA"),
    (197, "ldap_escape_filter_element"),
    (200, "ldap_memfree"),
    (207, "ldap_search_sA"),
    (211, "ldap_set_option"),
    (212, "ldap_set_optionA"),
    (215, "ldap_simple_bind_sA"),
    (220, "ldap_ufn2dn"),
    (221, "ldap_ufn2dnA"),
    (222, "ldap_ufn2dnW"),
    (223, "ldap_value_freeA"),
    (224, "ldap_value_freeW"),
    (230, "ldap_check_filterA"),
    (231, "ldap_check_filterW"),
    (232, "ldap_dn2ufnA"),
    (300, "ber_init"),
    (301, "ber_free"),
    (302, "ber_bvecfree"),
    (303, "ber_bvdup"),
    (304, "ber_alloc_t"),
    (305, "ber_skip_tag"),
    (306, "ber_peek_tag"),
    (307, "ber_first_element"),
    (308, "ber_next_element"),
    (309, "ber_flatten"),
    (310, "ber_printf"),
    (311, "ber_scanf"),
];

// Standard LDAP result / client error codes (winldap.h / RFC 4511)
const LDAP_SUCCESS: u32 = 0x00;
const LDAP_OPERATIONS_ERROR: u32 = 0x01;
const LDAP_PROTOCOL_ERROR: u32 = 0x02;
const LDAP_TIMELIMIT_EXCEEDED: u32 = 0x03;
const LDAP_SIZELIMIT_EXCEEDED: u32 = 0x04;
const LDAP_AUTH_METHOD_NOT_SUPPORTED: u32 = 0x07;
const LDAP_NO_SUCH_OBJECT: u32 = 0x20;
const LDAP_INVALID_DN_SYNTAX: u32 = 0x22;
const LDAP_INVALID_CREDENTIALS: u32 = 0x31;
const LDAP_INSUFFICIENT_RIGHTS: u32 = 0x32;
const LDAP_UNWILLING_TO_PERFORM: u32 = 0x35;
const LDAP_SERVER_DOWN: u32 = 0x51;
const LDAP_LOCAL_ERROR: u32 = 0x52;
const LDAP_ENCODING_ERROR: u32 = 0x53;
const LDAP_DECODING_ERROR: u32 = 0x54;
const LDAP_TIMEOUT: u32 = 0x55;
const LDAP_FILTER_ERROR: u32 = 0x57;
const LDAP_PARAM_ERROR: u32 = 0x59;
const LDAP_NO_MEMORY: u32 = 0x5A;
const LDAP_CONNECT_ERROR: u32 = 0x5B;
const LDAP_NOT_SUPPORTED: u32 = 0x5C;

// Option identifiers (winldap.h)
const LDAP_OPT_DEREF: i32 = 0x02;
const LDAP_OPT_SIZELIMIT: i32 = 0x03;
const LDAP_OPT_TIMELIMIT: i32 = 0x04;
const LDAP_OPT_REFERRALS: i32 = 0x08;
const LDAP_OPT_SSL: i32 = 0x0A;
const LDAP_OPT_PROTOCOL_VERSION: i32 = 0x11;
const LDAP_OPT_SEND_TIMEOUT: i32 = 0x42;
const LDAP_OPT_TCP_KEEPALIVE: i32 = 0x40;
const LDAP_OPT_NETWORK_TIMEOUT: i32 = 0x5005;

// RFC 4511 protocolOp tags
const TAG_BOOLEAN: u8 = 0x01;
const TAG_INTEGER: u8 = 0x02;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_ENUMERATED: u8 = 0x0A;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_SET: u8 = 0x31;
const TAG_BIND_REQUEST: u8 = 0x60;
const TAG_BIND_RESPONSE: u8 = 0x61;
const TAG_UNBIND_REQUEST: u8 = 0x42;
const TAG_SEARCH_REQUEST: u8 = 0x63;
const TAG_SEARCH_RESULT_ENTRY: u8 = 0x64;
const TAG_SEARCH_RESULT_DONE: u8 = 0x65;
const TAG_SEARCH_RESULT_REF: u8 = 0x73;

const MAX_BER_LEN: usize = 16 * 1024 * 1024;

fn is_offline() -> bool {
    std::env::var("PORT_OFFLINE")
        .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

// ---------------------------------------------------------------------------
// Minimal RFC 4511 BER encoder / decoder
// ---------------------------------------------------------------------------

fn ber_push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = (len as u64).to_be_bytes();
        let first = bytes.iter().position(|&b| b != 0).unwrap_or(7);
        let n = 8 - first;
        out.push(0x80 | (n as u8));
        out.extend_from_slice(&bytes[first..]);
    }
}

fn ber_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + value.len());
    out.push(tag);
    ber_push_len(&mut out, value.len());
    out.extend_from_slice(value);
    out
}

fn ber_int_bytes(v: i64) -> Vec<u8> {
    let raw = v.to_be_bytes();
    let mut start = 0usize;
    while start < 7 {
        let cur = raw[start];
        let next = raw[start + 1];
        if (cur == 0x00 && (next & 0x80) == 0) || (cur == 0xFF && (next & 0x80) != 0) {
            start += 1;
        } else {
            break;
        }
    }
    raw[start..].to_vec()
}

fn ber_integer(v: i64) -> Vec<u8> {
    ber_tlv(TAG_INTEGER, &ber_int_bytes(v))
}

fn ber_enumerated(v: i64) -> Vec<u8> {
    ber_tlv(TAG_ENUMERATED, &ber_int_bytes(v))
}

fn ber_boolean(v: bool) -> Vec<u8> {
    ber_tlv(TAG_BOOLEAN, &[if v { 0xFF } else { 0x00 }])
}

fn ber_octet_string(s: &[u8]) -> Vec<u8> {
    ber_tlv(TAG_OCTET_STRING, s)
}

#[derive(Debug)]
struct BerElem<'a> {
    tag: u8,
    val: &'a [u8],
}

fn ber_decode_one(buf: &[u8]) -> Result<(BerElem<'_>, &[u8]), u32> {
    if buf.len() < 2 {
        return Err(LDAP_DECODING_ERROR);
    }
    let tag = buf[0];
    let mut pos = 1usize;
    // Skip extended tag octets if present
    if (tag & 0x1F) == 0x1F {
        while pos < buf.len() && (buf[pos] & 0x80) != 0 {
            pos += 1;
        }
        pos += 1;
        if pos >= buf.len() {
            return Err(LDAP_DECODING_ERROR);
        }
    }
    let first_len = buf[pos];
    pos += 1;
    let len = if (first_len & 0x80) == 0 {
        first_len as usize
    } else {
        let n = (first_len & 0x7F) as usize;
        if n == 0 || n > 4 || pos + n > buf.len() {
            return Err(LDAP_DECODING_ERROR);
        }
        let mut l = 0usize;
        for &b in &buf[pos..pos + n] {
            l = (l << 8) | (b as usize);
        }
        pos += n;
        l
    };
    if len > MAX_BER_LEN || pos.checked_add(len).is_none_or(|e| e > buf.len()) {
        return Err(LDAP_DECODING_ERROR);
    }
    Ok((BerElem { tag, val: &buf[pos..pos + len] }, &buf[pos + len..]))
}

fn ber_decode_int(val: &[u8]) -> Result<i64, u32> {
    if val.is_empty() || val.len() > 8 {
        return Err(LDAP_DECODING_ERROR);
    }
    let mut acc: i64 = if (val[0] & 0x80) != 0 { -1 } else { 0 };
    for &b in val {
        acc = (acc << 8) | (b as i64);
    }
    Ok(acc)
}

fn read_ber_message_from_stream(stream: &mut TcpStream) -> Result<Vec<u8>, u32> {
    let mut header = Vec::with_capacity(8);
    let mut b = [0u8; 1];
    stream.read_exact(&mut b).map_err(|e| map_io_err(&e))?;
    header.push(b[0]);
    if (b[0] & 0x1F) == 0x1F {
        loop {
            stream.read_exact(&mut b).map_err(|e| map_io_err(&e))?;
            header.push(b[0]);
            if (b[0] & 0x80) == 0 {
                break;
            }
            if header.len() > 8 {
                return Err(LDAP_DECODING_ERROR);
            }
        }
    }
    stream.read_exact(&mut b).map_err(|e| map_io_err(&e))?;
    header.push(b[0]);
    let len = if (b[0] & 0x80) == 0 {
        b[0] as usize
    } else {
        let n = (b[0] & 0x7F) as usize;
        if n == 0 || n > 4 {
            return Err(LDAP_DECODING_ERROR);
        }
        let mut lbuf = [0u8; 4];
        stream.read_exact(&mut lbuf[..n]).map_err(|e| map_io_err(&e))?;
        header.extend_from_slice(&lbuf[..n]);
        let mut l = 0usize;
        for &lb in &lbuf[..n] {
            l = (l << 8) | (lb as usize);
        }
        l
    };
    if len > MAX_BER_LEN {
        return Err(LDAP_DECODING_ERROR);
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut body).map_err(|e| map_io_err(&e))?;
    }
    header.extend_from_slice(&body);
    Ok(header)
}

fn map_io_err(e: &io::Error) -> u32 {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => LDAP_TIMEOUT,
        _ => LDAP_SERVER_DOWN,
    }
}

// ---------------------------------------------------------------------------
// RFC 4515 LDAP Search Filter parser -> RFC 4511 BER Filter
// ---------------------------------------------------------------------------

fn unescape_ldap_value(s: &str) -> Result<Vec<u8>, u32> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 2 >= bytes.len() {
                return Err(LDAP_FILTER_ERROR);
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| LDAP_FILTER_ERROR)?;
            let v = u8::from_str_radix(hex, 16).map_err(|_| LDAP_FILTER_ERROR)?;
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn encode_filter_str(raw: &str) -> Result<Vec<u8>, u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return encode_filter_str("(objectClass=*)");
    }
    let (ber, rest) = parse_filter_node(trimmed)?;
    if !rest.trim().is_empty() {
        return Err(LDAP_FILTER_ERROR);
    }
    Ok(ber)
}

fn parse_filter_node(s: &str) -> Result<(Vec<u8>, &str), u32> {
    let s = s.trim_start();
    if !s.starts_with('(') {
        // Tolerate bare `attr=val` filters by wrapping them.
        let inner = encode_simple_filter(s)?;
        return Ok((inner, ""));
    }
    // Find matching closing paren
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut end = None;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                end = Some(idx);
                break;
            }
        }
    }
    let end = end.ok_or(LDAP_FILTER_ERROR)?;
    let inner = &s[1..end];
    let rest = &s[end + 1..];
    if inner.is_empty() {
        return Err(LDAP_FILTER_ERROR);
    }
    let first = inner.as_bytes()[0];
    if first == b'&' || first == b'|' {
        let tag = if first == b'&' { 0xA0 } else { 0xA1 };
        let mut children = Vec::new();
        let mut cur = inner[1..].trim();
        if cur.is_empty() {
            return Err(LDAP_FILTER_ERROR);
        }
        while !cur.is_empty() {
            let (child, rem) = parse_filter_node(cur)?;
            children.extend_from_slice(&child);
            cur = rem.trim();
        }
        return Ok((ber_tlv(tag, &children), rest));
    }
    if first == b'!' {
        let (child, rem) = parse_filter_node(&inner[1..])?;
        if !rem.trim().is_empty() {
            return Err(LDAP_FILTER_ERROR);
        }
        return Ok((ber_tlv(0xA2, &child), rest));
    }
    Ok((encode_simple_filter(inner)?, rest))
}

fn encode_simple_filter(expr: &str) -> Result<Vec<u8>, u32> {
    let (attr, op, val) = if let Some((a, v)) = expr.split_once(">=") {
        (a.trim(), ">=", v)
    } else if let Some((a, v)) = expr.split_once("<=") {
        (a.trim(), "<=", v)
    } else if let Some((a, v)) = expr.split_once("~=") {
        (a.trim(), "~=", v)
    } else if let Some((a, v)) = expr.split_once('=') {
        (a.trim(), "=", v)
    } else {
        return Err(LDAP_FILTER_ERROR);
    };
    if attr.is_empty() {
        return Err(LDAP_FILTER_ERROR);
    }
    if op == "=" && val == "*" {
        // present [7] AttributeDescription
        return Ok(ber_tlv(0x87, attr.as_bytes()));
    }
    if op == "=" && val.contains('*') {
        // substrings [4] SEQUENCE { type, SEQUENCE OF CHOICE { [0] initial, [1] any, [2] final } }
        let parts: Vec<&str> = val.split('*').collect();
        let mut seq_body = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() {
                continue;
            }
            let unesc = unescape_ldap_value(part)?;
            let tag = if i == 0 {
                0x80 // initial
            } else if i + 1 == parts.len() {
                0x82 // final
            } else {
                0x81 // any
            };
            seq_body.extend_from_slice(&ber_tlv(tag, &unesc));
        }
        let mut body = ber_octet_string(attr.as_bytes());
        body.extend_from_slice(&ber_tlv(TAG_SEQUENCE, &seq_body));
        return Ok(ber_tlv(0xA4, &body));
    }
    let tag = match op {
        "=" => 0xA3,  // equalityMatch
        ">=" => 0xA5, // greaterOrEqual
        "<=" => 0xA6, // lessOrEqual
        "~=" => 0xA8, // approxMatch
        _ => return Err(LDAP_FILTER_ERROR),
    };
    let val_bytes = unescape_ldap_value(val)?;
    let mut ava = ber_octet_string(attr.as_bytes());
    ava.extend_from_slice(&ber_octet_string(&val_bytes));
    Ok(ber_tlv(tag, &ava))
}

// ---------------------------------------------------------------------------
// LDAP Session, Messages, Entries, Attributes, and BerVal ABI
// ---------------------------------------------------------------------------

struct LdapSession {
    host: String,
    port: u16,
    protocol_version: u32,
    size_limit: u32,
    time_limit: u32,
    deref_aliases: u32,
    io_timeout_secs: u64,
    next_msg_id: i64,
    stream: Option<TcpStream>,
}

impl LdapSession {
    fn ensure_connected(&mut self) -> Result<&mut TcpStream, u32> {
        if is_offline() {
            return Err(LDAP_SERVER_DOWN);
        }
        if self.stream.is_none() {
            let host = if self.host.is_empty() { "127.0.0.1" } else { self.host.as_str() };
            let addr_str = format!("{host}:{}", self.port);
            let mut addrs = addr_str.to_socket_addrs().map_err(|_| LDAP_SERVER_DOWN)?;
            let timeout = Duration::from_secs(self.io_timeout_secs.max(1));
            let mut last_err = LDAP_SERVER_DOWN;
            let mut connected = None;
            for addr in addrs.by_ref() {
                match TcpStream::connect_timeout(&addr, timeout) {
                    Ok(s) => {
                        let _ = s.set_read_timeout(Some(timeout));
                        let _ = s.set_write_timeout(Some(timeout));
                        connected = Some(s);
                        break;
                    }
                    Err(e) => last_err = map_io_err(&e),
                }
            }
            let stream = connected.ok_or(last_err)?;
            self.stream = Some(stream);
        }
        Ok(self.stream.as_mut().unwrap())
    }

    fn alloc_msg_id(&mut self) -> i64 {
        let id = self.next_msg_id;
        self.next_msg_id = if id >= i32::MAX as i64 { 1 } else { id + 1 };
        id
    }
}

struct LdapEntryNode {
    dn: String,
    attrs: Vec<(String, Vec<Vec<u8>>)>,
    next: *mut LdapEntryNode,
}

struct LdapMessage {
    first: *mut LdapEntryNode,
    msg_type: u32,
}

impl Drop for LdapMessage {
    fn drop(&mut self) {
        let mut cur = self.first;
        while !cur.is_null() {
            unsafe {
                let node = Box::from_raw(cur);
                cur = node.next;
            }
        }
    }
}

#[repr(C)]
pub struct BerVal {
    pub bv_len: u32,
    pub bv_val: *mut u8,
}
const _: () = assert!(std::mem::size_of::<BerVal>() == 16);
const _: () = assert!(std::mem::offset_of!(BerVal, bv_val) == 8);

// Win64 LDAPControlA/W embeds the berval header but owns its OID and
// value allocations separately. The critical flag is a one-byte BOOLEAN.
#[repr(C)]
pub struct LdapControl<T> {
    pub oid: *mut T,
    pub value: BerVal,
    pub critical: u8,
}
const _: () = assert!(std::mem::size_of::<LdapControl<u8>>() == 32);
const _: () = assert!(std::mem::offset_of!(LdapControl<u16>, value) == 8);
const _: () = assert!(std::mem::offset_of!(LdapControl<u16>, critical) == 24);

fn parse_host_and_port(raw_host: &str, default_port: u32) -> (String, u16) {
    let port_fallback = if default_port == 0 { 389 } else { default_port.min(65535) as u16 };
    let first = raw_host.split_whitespace().next().unwrap_or("").trim();
    if first.is_empty() {
        return ("127.0.0.1".into(), port_fallback);
    }
    let stripped = first
        .strip_prefix("ldap://")
        .or_else(|| first.strip_prefix("LDAP://"))
        .unwrap_or(first)
        .trim_end_matches('/');
    if let Some(rest) = stripped.strip_prefix('[') {
        if let Some((ip, after)) = rest.split_once(']') {
            if let Some(pstr) = after.strip_prefix(':') {
                if let Ok(p) = pstr.parse::<u16>() {
                    return (ip.to_string(), p);
                }
            }
            return (ip.to_string(), port_fallback);
        }
    }
    if let Some((h, pstr)) = stripped.rsplit_once(':') {
        if !h.contains(':') {
            if let Ok(p) = pstr.parse::<u16>() {
                return (h.to_string(), p);
            }
        }
    }
    (stripped.to_string(), port_fallback)
}

unsafe fn alloc_heap_bytes(bytes: &[u8]) -> LPSTR {
    let Some(size) = bytes.len().checked_add(1) else {
        return ptr::null_mut();
    };
    let out = crate::heap::alloc(size, false).cast::<u8>();
    if !out.is_null() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        out.add(bytes.len()).write(0);
    }
    out
}

unsafe fn alloc_heap_cstr(s: &str) -> LPSTR {
    alloc_heap_bytes(s.as_bytes())
}

unsafe fn alloc_heap_wstr(s: &str) -> LPWSTR {
    let units = crate::strings::to_wide_z(s);
    let size = std::mem::size_of_val(units.as_slice());
    let out = crate::heap::alloc(size, false).cast::<u16>();
    if !out.is_null() {
        ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), out.cast::<u8>(), size);
    }
    out
}

// Keep the header and payload in one allocation like Wine's bervalWtoW.
// The trailing zero is a convenience for existing callers and is not counted.
unsafe fn alloc_berval(bytes: &[u8]) -> *mut BerVal {
    if bytes.len() > MAX_BER_LEN {
        return ptr::null_mut();
    }
    let size = std::mem::size_of::<BerVal>() + bytes.len() + 1;
    let bv = crate::heap::alloc(size, false).cast::<BerVal>();
    if !bv.is_null() {
        let data = bv.add(1).cast::<u8>();
        ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        data.add(bytes.len()).write(0);
        bv.write_unaligned(BerVal {
            bv_len: bytes.len() as u32,
            bv_val: data,
        });
    }
    bv
}

// Validate explicit spans before creating a Rust slice. For guest heap
// allocations a readable VM region may extend well past the logical block.
// As with VirtualQuery, callers must keep the mapping stable during the call.
unsafe fn guest_span<T>(src: *const T, count: usize, write: bool) -> bool {
    if count == 0 {
        return true;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    !src.is_null()
        && bytes <= isize::MAX as usize
        && crate::kernel32::memory::inaccessible(src as usize, bytes, write).is_none()
        && crate::heap::size(src.cast_mut().cast()).is_none_or(|size| bytes <= size)
}

// A vector may end in the last readable byte of a page, and the pointer
// slots (or WCHARs) themselves can straddle a page boundary. Probe one
// 4 KiB guest page at a time, including the whole of a straddling slot.
unsafe fn terminated_len<T: Copy>(
    src: *const T,
    limit: usize,
    is_end: impl Fn(T) -> bool,
) -> Option<usize> {
    let width = std::mem::size_of::<T>();
    if src.is_null() || crate::kernel32::memory::inaccessible(src as usize, width, false).is_some()
    {
        return None;
    }
    let bytes = crate::heap::size(src.cast_mut().cast())
        .unwrap_or(limit)
        .min(limit);
    let slots = bytes / width;
    let mut index = 0;
    while index < slots {
        let start = src.wrapping_add(index) as usize;
        let page_left = 0x1000 - (start & 0xfff);
        let count = (page_left / width).max(1).min(slots - index);
        if crate::kernel32::memory::inaccessible(start, count * width, false).is_some() {
            return None;
        }
        for i in index..index + count {
            if is_end(src.wrapping_add(i).read_unaligned()) {
                return Some(i);
            }
        }
        index += count;
    }
    None
}

unsafe fn guest_bytes<'a>(src: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if len > MAX_BER_LEN || !guest_span(src, len, false) {
        return None;
    }
    Some(std::slice::from_raw_parts(src, len))
}

unsafe fn guest_cstr<'a>(src: *const u8) -> Option<&'a [u8]> {
    let len = terminated_len(src, MAX_BER_LEN + 1, |b| b == 0)?;
    Some(std::slice::from_raw_parts(src, len))
}

unsafe fn berval_bytes<'a>(bv: *const BerVal) -> Option<&'a [u8]> {
    if !guest_span(bv, 1, false) {
        return None;
    }
    let value = bv.read_unaligned();
    guest_bytes(value.bv_val, value.bv_len as usize)
}

unsafe fn count_values<T>(values: *const *mut T) -> u32 {
    if values.is_null() {
        return 0;
    }
    match terminated_len(values, MAX_BER_LEN, |p| p.is_null()) {
        Some(count) => count as u32,
        None => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

unsafe fn free_array<T>(values: *mut *mut T, mut release: impl FnMut(*mut T)) {
    if !values.is_null() {
        // Owned vectors are allocated by alloc_values. Never walk past the
        // actual allocation even if a guest overwrote its NULL sentinel.
        let Some(bytes) = crate::heap::size(values.cast()) else {
            return;
        };
        if let Some(count) = terminated_len(values, bytes, |p| p.is_null()) {
            for i in 0..count {
                release(values.add(i).read_unaligned());
            }
        }
        crate::heap::free(values.cast());
    }
}

unsafe fn free_values<T>(values: *mut *mut T) {
    free_array(values, |p| {
        crate::heap::free(p.cast());
    });
}

unsafe fn free_control<T>(control: *mut LdapControl<T>) {
    if guest_span(control, 1, false) {
        let fields = control.read_unaligned();
        crate::heap::free(fields.oid.cast());
        crate::heap::free(fields.value.bv_val.cast());
        crate::heap::free(control.cast());
    }
}

// Each element is independently releasable. Keep a NULL sentinel after the
// initialized prefix so the ordinary destructor handles partial failure too.
unsafe fn alloc_values<T, I: ExactSizeIterator>(
    items: I,
    mut allocate: impl FnMut(I::Item) -> *mut T,
) -> *mut *mut T {
    let Some(size) = items
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<*mut T>()))
    else {
        return ptr::null_mut();
    };
    let values = crate::heap::alloc(size, false).cast::<*mut T>();
    if !values.is_null() {
        values.write_unaligned(ptr::null_mut());
        for (index, item) in items.enumerate() {
            let value = allocate(item);
            if value.is_null() {
                free_values(values);
                return ptr::null_mut();
            }
            values.add(index).write_unaligned(value);
            values.add(index + 1).write_unaligned(ptr::null_mut());
        }
    }
    values
}

fn parse_ldap_result_code(body: &[u8]) -> Result<u32, u32> {
    let (res_code_elem, _) = ber_decode_one(body)?;
    if res_code_elem.tag != TAG_ENUMERATED {
        return Err(LDAP_DECODING_ERROR);
    }
    let code = ber_decode_int(res_code_elem.val)?;
    Ok(code.max(0) as u32)
}

fn parse_search_result_entry(body: &[u8]) -> Result<LdapEntryNode, u32> {
    let (dn_elem, rest) = ber_decode_one(body)?;
    if dn_elem.tag != TAG_OCTET_STRING {
        return Err(LDAP_DECODING_ERROR);
    }
    let dn = String::from_utf8_lossy(dn_elem.val).into_owned();
    let (attrs_seq, _) = ber_decode_one(rest)?;
    if attrs_seq.tag != TAG_SEQUENCE {
        return Err(LDAP_DECODING_ERROR);
    }

    let mut attrs = Vec::new();
    let mut cur = attrs_seq.val;
    while !cur.is_empty() {
        let (pa_elem, next_cur) = ber_decode_one(cur)?;
        cur = next_cur;
        if pa_elem.tag != TAG_SEQUENCE {
            return Err(LDAP_DECODING_ERROR);
        }
        let (name_elem, pa_rest) = ber_decode_one(pa_elem.val)?;
        if name_elem.tag != TAG_OCTET_STRING {
            return Err(LDAP_DECODING_ERROR);
        }
        let attr_name = String::from_utf8_lossy(name_elem.val).into_owned();
        let (vals_set, _) = ber_decode_one(pa_rest)?;
        if vals_set.tag != TAG_SET {
            return Err(LDAP_DECODING_ERROR);
        }
        let mut vals = Vec::new();
        let mut vcur = vals_set.val;
        while !vcur.is_empty() {
            let (v_elem, next_v) = ber_decode_one(vcur)?;
            vcur = next_v;
            if v_elem.tag != TAG_OCTET_STRING {
                return Err(LDAP_DECODING_ERROR);
            }
            vals.push(v_elem.val.to_vec());
        }
        attrs.push((attr_name, vals));
    }

    Ok(LdapEntryNode {
        dn,
        attrs,
        next: std::ptr::null_mut(),
    })
}

// ---------------------------------------------------------------------------
// Exported wldap32.dll functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ldap_initA(host_name: LPCSTR, port_number: u32) -> usize {
    let raw_host = crate::strings::from_ansi_opt(host_name).unwrap_or_default();
    let (host, port) = parse_host_and_port(&raw_host, port_number);
    let session = Box::new(LdapSession {
        host,
        port,
        protocol_version: 3,
        size_limit: 0,
        time_limit: 0,
        deref_aliases: 0,
        io_timeout_secs: 10,
        next_msg_id: 1,
        stream: None,
    });
    Box::into_raw(session) as usize
}

pub unsafe extern "win64" fn ldap_set_optionA(
    ld: usize,
    option: i32,
    invalue: *const c_void,
) -> u32 {
    if ld == 0 {
        return LDAP_PARAM_ERROR;
    }
    let session = &mut *(ld as *mut LdapSession);
    match option {
        LDAP_OPT_PROTOCOL_VERSION => {
            if invalue.is_null() {
                return LDAP_PARAM_ERROR;
            }
            let ver = std::ptr::read_unaligned(invalue as *const u32);
            if ver != 2 && ver != 3 {
                return LDAP_PARAM_ERROR;
            }
            session.protocol_version = ver;
            LDAP_SUCCESS
        }
        LDAP_OPT_SIZELIMIT => {
            if !invalue.is_null() {
                session.size_limit = std::ptr::read_unaligned(invalue as *const u32);
            }
            LDAP_SUCCESS
        }
        LDAP_OPT_TIMELIMIT | LDAP_OPT_SEND_TIMEOUT => {
            if !invalue.is_null() {
                let secs = std::ptr::read_unaligned(invalue as *const u32);
                session.time_limit = secs;
                if secs > 0 {
                    session.io_timeout_secs = secs as u64;
                }
            }
            LDAP_SUCCESS
        }
        LDAP_OPT_NETWORK_TIMEOUT => {
            if !invalue.is_null() {
                // timeval { tv_sec: i32/i64, tv_usec: i32 }
                let secs = std::ptr::read_unaligned(invalue as *const i32);
                if secs > 0 {
                    session.io_timeout_secs = secs as u64;
                }
            }
            LDAP_SUCCESS
        }
        LDAP_OPT_DEREF => {
            if !invalue.is_null() {
                session.deref_aliases = std::ptr::read_unaligned(invalue as *const u32);
            }
            LDAP_SUCCESS
        }
        LDAP_OPT_REFERRALS | LDAP_OPT_TCP_KEEPALIVE => LDAP_SUCCESS,
        LDAP_OPT_SSL => {
            let on = (invalue as usize) == 1
                || (!invalue.is_null()
                    && (invalue as usize) > 0x1000
                    && std::ptr::read_unaligned(invalue as *const u32) != 0);
            if on {
                LDAP_NOT_SUPPORTED
            } else {
                LDAP_SUCCESS
            }
        }
        _ => LDAP_SUCCESS,
    }
}

pub unsafe extern "win64" fn ldap_simple_bind_sA(
    ld: usize,
    dn: LPCSTR,
    passwd: LPCSTR,
) -> u32 {
    if ld == 0 {
        return LDAP_PARAM_ERROR;
    }
    let session = &mut *(ld as *mut LdapSession);
    let dn_str = crate::strings::from_ansi_opt(dn).unwrap_or_default();
    let pw_str = crate::strings::from_ansi_opt(passwd).unwrap_or_default();

    let msg_id = session.alloc_msg_id();
    let version = session.protocol_version as i64;
    let mut bind_body = ber_integer(version);
    bind_body.extend_from_slice(&ber_octet_string(dn_str.as_bytes()));
    bind_body.extend_from_slice(&ber_tlv(0x80, pw_str.as_bytes())); // simple auth [0]

    let mut msg_body = ber_integer(msg_id);
    msg_body.extend_from_slice(&ber_tlv(TAG_BIND_REQUEST, &bind_body));
    let packet = ber_tlv(TAG_SEQUENCE, &msg_body);

    let stream = match session.ensure_connected() {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = stream.write_all(&packet) {
        session.stream = None;
        return map_io_err(&e);
    }

    let raw = match read_ber_message_from_stream(stream) {
        Ok(r) => r,
        Err(e) => {
            session.stream = None;
            return e;
        }
    };
    let (seq, _) = match ber_decode_one(&raw) {
        Ok(v) if v.0.tag == TAG_SEQUENCE => v,
        _ => return LDAP_DECODING_ERROR,
    };
    let (id_elem, rest) = match ber_decode_one(seq.val) {
        Ok(v) if v.0.tag == TAG_INTEGER => v,
        _ => return LDAP_DECODING_ERROR,
    };
    if ber_decode_int(id_elem.val).ok() != Some(msg_id) {
        return LDAP_PROTOCOL_ERROR;
    }
    let (op, _) = match ber_decode_one(rest) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if op.tag != TAG_BIND_RESPONSE {
        return LDAP_PROTOCOL_ERROR;
    }
    parse_ldap_result_code(op.val).unwrap_or(LDAP_DECODING_ERROR)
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
    if !res.is_null() {
        std::ptr::write_unaligned(res, 0);
    }
    if ld == 0 || res.is_null() {
        return LDAP_PARAM_ERROR;
    }
    let session = &mut *(ld as *mut LdapSession);
    let base_str = crate::strings::from_ansi_opt(base).unwrap_or_default();
    let filter_str = crate::strings::from_ansi_opt(filter).unwrap_or_else(|| "(objectClass=*)".into());
    let filter_ber = match encode_filter_str(&filter_str) {
        Ok(b) => b,
        Err(e) => return e,
    };

    let mut attr_list_ber = Vec::new();
    if !attrs.is_null() {
        let mut i = 0usize;
        loop {
            let ap = std::ptr::read_unaligned(attrs.add(i));
            if ap.is_null() {
                break;
            }
            let a = crate::strings::from_ansi(ap);
            attr_list_ber.extend_from_slice(&ber_octet_string(a.as_bytes()));
            i += 1;
        }
    }

    let msg_id = session.alloc_msg_id();
    let mut req_body = ber_octet_string(base_str.as_bytes());
    req_body.extend_from_slice(&ber_enumerated(scope.min(2) as i64));
    req_body.extend_from_slice(&ber_enumerated(session.deref_aliases.min(3) as i64));
    req_body.extend_from_slice(&ber_integer(session.size_limit as i64));
    req_body.extend_from_slice(&ber_integer(session.time_limit as i64));
    req_body.extend_from_slice(&ber_boolean(attrsonly != 0));
    req_body.extend_from_slice(&filter_ber);
    req_body.extend_from_slice(&ber_tlv(TAG_SEQUENCE, &attr_list_ber));

    let mut msg_body = ber_integer(msg_id);
    msg_body.extend_from_slice(&ber_tlv(TAG_SEARCH_REQUEST, &req_body));
    let packet = ber_tlv(TAG_SEQUENCE, &msg_body);

    let stream = match session.ensure_connected() {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = stream.write_all(&packet) {
        session.stream = None;
        return map_io_err(&e);
    }

    let mut first: *mut LdapEntryNode = std::ptr::null_mut();
    let mut tail: *mut LdapEntryNode = std::ptr::null_mut();

    let final_code = loop {
        let raw = match read_ber_message_from_stream(stream) {
            Ok(r) => r,
            Err(e) => {
                session.stream = None;
                let _ = Box::new(LdapMessage {
                    first,
                    msg_type: TAG_SEARCH_RESULT_DONE as u32,
                });
                return e;
            }
        };
        let (seq, _) = match ber_decode_one(&raw) {
            Ok(v) if v.0.tag == TAG_SEQUENCE => v,
            _ => {
                let _ = Box::new(LdapMessage {
                    first,
                    msg_type: TAG_SEARCH_RESULT_DONE as u32,
                });
                return LDAP_DECODING_ERROR;
            }
        };
        let (id_elem, rest) = match ber_decode_one(seq.val) {
            Ok(v) if v.0.tag == TAG_INTEGER => v,
            _ => {
                let _ = Box::new(LdapMessage {
                    first,
                    msg_type: TAG_SEARCH_RESULT_DONE as u32,
                });
                return LDAP_DECODING_ERROR;
            }
        };
        if ber_decode_int(id_elem.val).ok() != Some(msg_id) {
            continue;
        }
        let (op, _) = match ber_decode_one(rest) {
            Ok(v) => v,
            Err(e) => {
                let _ = Box::new(LdapMessage {
                    first,
                    msg_type: TAG_SEARCH_RESULT_DONE as u32,
                });
                return e;
            }
        };
        match op.tag {
            TAG_SEARCH_RESULT_ENTRY => match parse_search_result_entry(op.val) {
                Ok(node) => {
                    let raw_node = Box::into_raw(Box::new(node));
                    if first.is_null() {
                        first = raw_node;
                        tail = raw_node;
                    } else {
                        (&mut *tail).next = raw_node;
                        tail = raw_node;
                    }
                }
                Err(e) => {
                    let _ = Box::new(LdapMessage {
                        first,
                        msg_type: TAG_SEARCH_RESULT_DONE as u32,
                    });
                    return e;
                }
            },
            TAG_SEARCH_RESULT_REF => {
                // Skip search continuation references.
            }
            TAG_SEARCH_RESULT_DONE => {
                break parse_ldap_result_code(op.val).unwrap_or(LDAP_DECODING_ERROR);
            }
            _ => {
                let _ = Box::new(LdapMessage {
                    first,
                    msg_type: TAG_SEARCH_RESULT_DONE as u32,
                });
                return LDAP_PROTOCOL_ERROR;
            }
        }
    };

    let msg = Box::into_raw(Box::new(LdapMessage {
        first,
        msg_type: TAG_SEARCH_RESULT_DONE as u32,
    }));
    std::ptr::write_unaligned(res, msg as usize);
    final_code
}

pub unsafe extern "win64" fn ldap_first_entry(_ld: usize, res: usize) -> usize {
    if res == 0 {
        return 0;
    }
    let msg = &*(res as *const LdapMessage);
    msg.first as usize
}

pub unsafe extern "win64" fn ldap_next_entry(_ld: usize, entry: usize) -> usize {
    if entry == 0 {
        return 0;
    }
    let node = &*(entry as *const LdapEntryNode);
    node.next as usize
}

pub unsafe extern "win64" fn ldap_get_dnA(_ld: usize, entry: usize) -> *mut u8 {
    if entry == 0 {
        return std::ptr::null_mut();
    }
    let node = &*(entry as *const LdapEntryNode);
    alloc_heap_cstr(&node.dn)
}

pub unsafe extern "win64" fn ldap_first_attributeA(
    _ld: usize,
    entry: usize,
    ptr: *mut usize,
) -> *mut u8 {
    if !ptr.is_null() {
        std::ptr::write_unaligned(ptr, 0);
    }
    if entry == 0 || ptr.is_null() {
        return std::ptr::null_mut();
    }
    let node = &*(entry as *const LdapEntryNode);
    if node.attrs.is_empty() {
        return std::ptr::null_mut();
    }
    let name = alloc_heap_cstr(&node.attrs[0].0);
    if !name.is_null() {
        ptr.write_unaligned(ber::Element::Attributes(1).into_handle());
    }
    name
}

pub unsafe extern "win64" fn ldap_next_attributeA(
    _ld: usize,
    entry: usize,
    ber: usize,
) -> *mut u8 {
    if entry == 0 || ber == 0 {
        return std::ptr::null_mut();
    }
    let node = &*(entry as *const LdapEntryNode);
    let Some(ber::Element::Attributes(index)) = ber::Element::get(ber) else {
        return ptr::null_mut();
    };
    let Some((name, _)) = node.attrs.get(*index) else {
        return ptr::null_mut();
    };
    *index += 1;
    alloc_heap_cstr(name)
}

pub unsafe extern "win64" fn ldap_get_values_lenA(
    _ld: usize,
    entry: usize,
    attr: LPCSTR,
) -> *mut *mut BerVal {
    if entry == 0 || attr.is_null() {
        return std::ptr::null_mut();
    }
    let target = crate::strings::from_ansi(attr);
    let node = &*(entry as *const LdapEntryNode);
    let Some((_, values)) = node
        .attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&target))
    else {
        return std::ptr::null_mut();
    };
    if values.is_empty() {
        return std::ptr::null_mut();
    }
    alloc_values(values.iter(), |bytes| alloc_berval(bytes))
}

pub unsafe extern "win64" fn ldap_count_values_len(values: *const *mut BerVal) -> u32 {
    count_values(values)
}

pub unsafe extern "win64" fn ldap_count_valuesA(values: *const LPSTR) -> u32 {
    count_values(values)
}

pub unsafe extern "win64" fn ldap_count_valuesW(values: *const LPWSTR) -> u32 {
    count_values(values)
}

pub unsafe extern "win64" fn ldap_value_free_len(values: *mut *mut BerVal) -> u32 {
    free_values(values);
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_value_freeA(values: *mut LPSTR) -> u32 {
    free_values(values);
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_value_freeW(values: *mut LPWSTR) -> u32 {
    free_values(values);
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_control_freeA(control: *mut LdapControl<u8>) -> u32 {
    free_control(control);
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_control_freeW(control: *mut LdapControl<u16>) -> u32 {
    free_control(control);
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_controls_freeA(controls: *mut *mut LdapControl<u8>) -> u32 {
    free_array(controls, |control| free_control(control));
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_controls_freeW(controls: *mut *mut LdapControl<u16>) -> u32 {
    free_array(controls, |control| free_control(control));
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_free_controlsA(controls: *mut *mut LdapControl<u8>) -> u32 {
    ldap_controls_freeA(controls)
}

pub unsafe extern "win64" fn ldap_free_controlsW(controls: *mut *mut LdapControl<u16>) -> u32 {
    ldap_controls_freeW(controls)
}

pub unsafe extern "win64" fn ber_bvdup(source: *const BerVal) -> *mut BerVal {
    match berval_bytes(source) {
        Some(bytes) => alloc_berval(bytes),
        None => ptr::null_mut(),
    }
}

pub unsafe extern "win64" fn ber_bvfree(value: *mut BerVal) {
    crate::heap::free(value.cast());
}

pub unsafe extern "win64" fn ber_bvecfree(values: *mut *mut BerVal) {
    free_values(values);
}

pub unsafe extern "win64" fn ldap_msgfree(msg: usize) -> u32 {
    if msg == 0 {
        return 0;
    }
    let boxed = Box::from_raw(msg as *mut LdapMessage);
    boxed.msg_type
}

pub unsafe extern "win64" fn ldap_memfreeA(p: *mut u8) {
    if !p.is_null() {
        crate::heap::free(p as *mut c_void);
    }
}

pub unsafe extern "win64" fn ldap_memfreeW(p: LPWSTR) {
    crate::heap::free(p.cast());
}

pub unsafe extern "win64" fn ber_alloc_t(options: i32) -> usize {
    const LBER_USE_DER: i32 = 1;
    if options != LBER_USE_DER {
        return 0;
    }
    ber::Element::Encoder(ber::Encoder::default()).into_handle()
}

pub unsafe extern "win64" fn ber_init(value: *const BerVal) -> usize {
    match ber::Decoder::init(value) {
        Some(reader) => ber::Element::Decoder(reader).into_handle(),
        None => 0,
    }
}

pub unsafe extern "win64" fn ber_free(ber: usize, _freebuf: i32) {
    // Attribute cursors never own the entry and codec handles always own
    // their private data. The corresponding WinBER fbuf values are 0 and 1.
    ber::Element::free(ber);
}

pub unsafe extern "win64" fn ber_flatten(ber: usize, output: *mut *mut BerVal) -> i32 {
    if output.is_null() {
        return -1;
    }
    let Some(element) = ber::Element::get(ber) else {
        return -1;
    };
    let copy = element.flatten();
    if copy.is_null() {
        return -1;
    }
    output.write_unaligned(copy);
    0
}

pub unsafe extern "win64" fn ber_peek_tag(ber: usize, len: *mut u32) -> u32 {
    ber::Element::decoder(ber).map_or(ber::ERROR, |d| d.tag(len, false))
}

pub unsafe extern "win64" fn ber_skip_tag(ber: usize, len: *mut u32) -> u32 {
    ber::Element::decoder(ber).map_or(ber::ERROR, |d| d.tag(len, true))
}

pub unsafe extern "win64" fn ber_first_element(
    ber: usize,
    len: *mut u32,
    opaque: *mut LPSTR,
) -> u32 {
    ber::Element::decoder(ber).map_or(ber::ERROR, |d| d.first(len, opaque))
}

pub unsafe extern "win64" fn ber_next_element(ber: usize, len: *mut u32, opaque: LPSTR) -> u32 {
    ber::Element::decoder(ber).map_or(ber::ERROR, |d| d.next(len, opaque))
}

win64_varargs_thunk!(ber_printf => ber_printf_impl);
unsafe extern "win64" fn ber_printf_impl(slots: *const u64) -> i32 {
    ber::format(slots, true)
}

win64_varargs_thunk!(ber_scanf => ber_scanf_impl);
unsafe extern "win64" fn ber_scanf_impl(slots: *const u64) -> i32 {
    // The thunk returns the same 32-bit EAX bits for LBER_ERROR and -1.
    ber::format(slots, false)
}

pub unsafe extern "win64" fn ldap_unbind_s(ld: usize) -> u32 {
    if ld == 0 {
        return LDAP_PARAM_ERROR;
    }
    let mut session = Box::from_raw(ld as *mut LdapSession);
    if let Some(ref mut stream) = session.stream {
        let msg_id = session.next_msg_id;
        let mut body = ber_integer(msg_id);
        body.extend_from_slice(&ber_tlv(TAG_UNBIND_REQUEST, &[]));
        let pkt = ber_tlv(TAG_SEQUENCE, &body);
        let _ = stream.write_all(&pkt);
    }
    LDAP_SUCCESS
}

// Both variants take raw bytes, including embedded zeros, even though the
// Wine .spec labels the first argument of the W export as wstr.
fn hex_pair(byte: u8) -> [u8; 2] {
    const HEX: &[u8] = b"0123456789ABCDEF";
    [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]
}

pub unsafe extern "win64" fn ldap_escape_filter_elementA(
    src: LPCSTR,
    len: u32,
    dst: LPSTR,
    capacity: u32,
) -> u32 {
    if src.is_null() {
        return if dst.is_null() { 1 } else { LDAP_PARAM_ERROR };
    }
    if len == u32::MAX || (!dst.is_null() && capacity <= len) {
        return LDAP_PARAM_ERROR;
    }
    let Some(bytes) = guest_bytes(src, len as usize) else {
        return LDAP_PARAM_ERROR;
    };
    let Some(size) = bytes.iter().try_fold(1u32, |n, b| {
        n.checked_add(if b.is_ascii_alphanumeric() { 1 } else { 3 })
    }) else {
        return LDAP_PARAM_ERROR;
    };
    if dst.is_null() {
        return size;
    }
    if capacity < size || !guest_span(dst, size as usize, true) {
        return LDAP_PARAM_ERROR;
    }
    let mut escaped = Vec::new();
    if escaped.try_reserve_exact(size as usize).is_err() {
        return LDAP_NO_MEMORY;
    }
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() {
            escaped.push(byte);
        } else {
            escaped.push(b'\\');
            escaped.extend_from_slice(&hex_pair(byte));
        }
    }
    escaped.push(0);
    ptr::copy_nonoverlapping(escaped.as_ptr(), dst, escaped.len());
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_escape_filter_elementW(
    src: LPCSTR,
    len: u32,
    dst: LPWSTR,
    _capacity: u32,
) -> u32 {
    // Native quirk documented in Wine dlls/wldap32/misc.c: the W variant
    // answers the same sizing query but rejects a non-null output buffer.
    if dst.is_null() {
        ldap_escape_filter_elementA(src, len, ptr::null_mut(), 0)
    } else {
        LDAP_PARAM_ERROR
    }
}

fn check_filter(text: &str) -> u32 {
    // WinLDAP checks whether the filter can be encoded locally.
    // Bound the depth before entering the recursive RFC 4515 encoder.
    let mut depth = 0usize;
    for b in text.bytes() {
        match b {
            b'(' if depth >= 128 => return LDAP_FILTER_ERROR,
            b'(' => depth += 1,
            b')' if depth == 0 => return LDAP_FILTER_ERROR,
            b')' => depth -= 1,
            _ => {}
        }
    }
    if depth != 0 || text.trim().is_empty() || encode_filter_str(text).is_err() {
        LDAP_FILTER_ERROR
    } else {
        LDAP_SUCCESS
    }
}

pub unsafe extern "win64" fn ldap_check_filterA(ld: usize, filter: LPCSTR) -> u32 {
    if ld == 0 || filter.is_null() {
        return LDAP_PARAM_ERROR;
    }
    check_filter(&crate::strings::from_ansi(filter))
}

pub unsafe extern "win64" fn ldap_check_filterW(ld: usize, filter: LPCWSTR) -> u32 {
    if ld == 0 || filter.is_null() {
        return LDAP_PARAM_ERROR;
    }
    check_filter(&crate::strings::from_wide(filter))
}

pub unsafe extern "win64" fn ldap_explode_dnA(dn: LPCSTR, notypes: u32) -> *mut LPSTR {
    let Some(names) = crate::strings::from_ansi_opt(dn).and_then(|s| dn::explode(&s, notypes != 0))
    else {
        return ptr::null_mut();
    };
    alloc_values(names.iter(), |name| alloc_heap_cstr(name))
}

pub unsafe extern "win64" fn ldap_explode_dnW(dn: LPCWSTR, notypes: u32) -> *mut LPWSTR {
    let Some(names) = crate::strings::from_wide_opt(dn).and_then(|s| dn::explode(&s, notypes != 0))
    else {
        return ptr::null_mut();
    };
    alloc_values(names.iter(), |name| alloc_heap_wstr(name))
}

pub unsafe extern "win64" fn ldap_dn2ufnA(dn: LPCSTR) -> LPSTR {
    match crate::strings::from_ansi_opt(dn).and_then(|s| dn::to_ufn(&s)) {
        Some(name) => alloc_heap_cstr(&name),
        None => ptr::null_mut(),
    }
}

pub unsafe extern "win64" fn ldap_dn2ufnW(dn: LPCWSTR) -> LPWSTR {
    match crate::strings::from_wide_opt(dn).and_then(|s| dn::to_ufn(&s)) {
        Some(name) => alloc_heap_wstr(&name),
        None => ptr::null_mut(),
    }
}

unsafe fn convert_ufn<T>(
    read: impl FnOnce() -> Option<String>,
    dst: *mut *mut T,
    allocate: unsafe fn(&str) -> *mut T,
) -> u32 {
    if dst.is_null() {
        return LDAP_PARAM_ERROR;
    }
    let name = read();
    dst.write_unaligned(ptr::null_mut());
    let Some(text) = name else {
        return LDAP_SUCCESS;
    };
    let value = dn::from_ufn(&text).unwrap_or(text);
    let result = allocate(&value);
    if result.is_null() {
        return LDAP_NO_MEMORY;
    }
    dst.write_unaligned(result);
    LDAP_SUCCESS
}

pub unsafe extern "win64" fn ldap_ufn2dnA(name: LPCSTR, dn: *mut LPSTR) -> u32 {
    convert_ufn(|| crate::strings::from_ansi_opt(name), dn, alloc_heap_cstr)
}

pub unsafe extern "win64" fn ldap_ufn2dnW(name: LPCWSTR, dn: *mut LPWSTR) -> u32 {
    convert_ufn(|| crate::strings::from_wide_opt(name), dn, alloc_heap_wstr)
}

pub unsafe extern "win64" fn LdapGetLastError() -> u32 {
    crate::teb::last_error()
}

pub unsafe extern "win64" fn LdapMapErrorToWin32(code: u32) -> u32 {
    // The LDAP client mapping is distinct from the HRESULTs used by ADSI.
    match code {
        LDAP_SUCCESS => err::ERROR_SUCCESS,
        LDAP_OPERATIONS_ERROR => 110, // ERROR_OPEN_FAILED
        LDAP_PROTOCOL_ERROR => 124,   // ERROR_INVALID_LEVEL
        LDAP_TIMELIMIT_EXCEEDED => err::ERROR_TIMEOUT,
        LDAP_SIZELIMIT_EXCEEDED | 0x09 | 0x0a | 0x5e | 0x5f => err::ERROR_MORE_DATA,
        LDAP_AUTH_METHOD_NOT_SUPPORTED | 0x08 | 0x30 | LDAP_INSUFFICIENT_RIGHTS | 0x43 | 0x45 => {
            err::ERROR_ACCESS_DENIED
        }
        0x0b => 1816, // ERROR_NOT_ENOUGH_QUOTA
        0x0c | LDAP_UNWILLING_TO_PERFORM | 0x42 | 0x47 | LDAP_NOT_SUPPORTED => 1003,
        0x10
        | 0x12
        | 0x13
        | LDAP_INVALID_DN_SYNTAX
        | 0x40
        | 0x41
        | LDAP_FILTER_ERROR
        | LDAP_PARAM_ERROR => err::ERROR_INVALID_PARAMETER,
        0x14 | 0x44 => err::ERROR_ALREADY_EXISTS,
        0x15 => err::ERROR_INVALID_NAME,
        LDAP_NO_SUCH_OBJECT => err::ERROR_FILE_NOT_FOUND,
        LDAP_INVALID_CREDENTIALS | 0x56 => 1323, // ERROR_WRONG_PASSWORD
        0x33 => 170,                             // ERROR_BUSY
        0x34 => 55,                              // ERROR_DEV_NOT_EXIST
        0x3c => 8261,                            // ERROR_DS_SORT_CONTROL_MISSING
        0x3d => 8262,                            // ERROR_DS_OFFSET_RANGE_ERROR
        0x46 => err::ERROR_INSUFFICIENT_BUFFER,
        LDAP_SERVER_DOWN => 58,                          // ERROR_BAD_NET_RESP
        LDAP_ENCODING_ERROR | LDAP_DECODING_ERROR => 59, // ERROR_UNEXP_NET_ERR
        LDAP_TIMEOUT => 1053,                            // ERROR_SERVICE_REQUEST_TIMEOUT
        0x58 => 1223,                                    // ERROR_CANCELLED
        LDAP_NO_MEMORY => err::ERROR_NOT_ENOUGH_MEMORY,
        LDAP_CONNECT_ERROR => 1225, // ERROR_CONNECTION_REFUSED
        0x5d => err::ERROR_NOT_FOUND,
        _ => 8341, // ERROR_DS_GENERIC_ERROR
    }
}

const LAST_LDAP_ERROR: u32 = 0x61;

fn ldap_error_text(code: u32) -> &'static std::ffi::CStr {
    match code {
        LDAP_SUCCESS => c"Success",
        LDAP_OPERATIONS_ERROR => c"Operations Error",
        LDAP_PROTOCOL_ERROR => c"Protocol Error",
        LDAP_TIMELIMIT_EXCEEDED => c"Time Limit Exceeded",
        LDAP_SIZELIMIT_EXCEEDED => c"Size Limit Exceeded",
        0x05 => c"Compare False",
        0x06 => c"Compare True",
        LDAP_AUTH_METHOD_NOT_SUPPORTED => c"Authentication Method Not Supported",
        0x08 => c"Strong Authentication Required",
        0x09 => c"Referral (v2)",
        0x0a => c"Referral",
        0x0b => c"Administration Limit Exceeded",
        0x0c => c"Unavailable Critical Extension",
        0x0d => c"Confidentiality Required",
        0x0e => c"SASL Bind in Progress",
        0x10 => c"No Such Attribute",
        0x11 => c"Undefined Type",
        0x12 => c"Inappropriate Matching",
        0x13 => c"Constraint Violation",
        0x14 => c"Attribute Or Value Exists",
        0x15 => c"Invalid Syntax",
        LDAP_NO_SUCH_OBJECT => c"No Such Object",
        0x21 => c"Alias Problem",
        LDAP_INVALID_DN_SYNTAX => c"Invalid DN Syntax",
        0x23 => c"Is Leaf",
        0x24 => c"Alias Dereference Problem",
        0x30 => c"Inappropriate Authentication",
        LDAP_INVALID_CREDENTIALS => c"Invalid Credentials",
        LDAP_INSUFFICIENT_RIGHTS => c"Insufficient Rights",
        0x33 => c"Busy",
        0x34 => c"Unavailable",
        LDAP_UNWILLING_TO_PERFORM => c"Unwilling To Perform",
        0x36 => c"Loop Detected",
        0x3c => c"Sort Control Missing",
        0x3d => c"Index range error",
        0x40 => c"Naming Violation",
        0x41 => c"Object Class Violation",
        0x42 => c"Not allowed on Non-leaf",
        0x43 => c"Not allowed on RDN",
        0x44 => c"Already Exists",
        0x45 => c"No Object Class Mods",
        0x46 => c"Results Too Large",
        0x47 => c"Affects Multiple DSAs",
        0x50 => c"Other",
        LDAP_SERVER_DOWN => c"Server Down",
        LDAP_LOCAL_ERROR => c"Local Error",
        LDAP_ENCODING_ERROR => c"Encoding Error",
        LDAP_DECODING_ERROR => c"Decoding Error",
        LDAP_TIMEOUT => c"Timeout",
        0x56 => c"Auth Unknown",
        LDAP_FILTER_ERROR => c"Filter Error",
        0x58 => c"User Canceled",
        LDAP_PARAM_ERROR => c"Parameter Error",
        LDAP_NO_MEMORY => c"No Memory",
        LDAP_CONNECT_ERROR => c"Can't connect to the LDAP server",
        LDAP_NOT_SUPPORTED => c"Operation not supported by this version of the LDAP protocol",
        0x5d => c"Specified control was not found in message",
        0x5e => c"No result present in message",
        0x5f => c"More results returned",
        0x60 => c"Loop while handling referrals",
        0x61 => c"Referral hop limit exceeded",
        0..=LAST_LDAP_ERROR => c"",
        _ => c"Local Error",
    }
}

// The returned strings are static. Do not allocate a guest-owned buffer here.
pub unsafe extern "win64" fn ldap_err2stringA(code: u32) -> LPCSTR {
    ldap_error_text(code).as_ptr().cast()
}

pub unsafe extern "win64" fn ldap_err2stringW(code: u32) -> LPCWSTR {
    // Keep the cache bounded even when the caller passes an unknown result code.
    const N: usize = LAST_LDAP_ERROR as usize + 1;
    static MESSAGES: [std::sync::OnceLock<Vec<u16>>; N] = [const { std::sync::OnceLock::new() }; N];
    let index = if code > LAST_LDAP_ERROR {
        LDAP_LOCAL_ERROR
    } else {
        code
    };
    MESSAGES[index as usize]
        .get_or_init(|| {
            ldap_error_text(index)
                .to_bytes_with_nul()
                .iter()
                .copied()
                .map(u16::from)
                .collect()
        })
        .as_ptr()
}

// WinLDAP delegates these two conversions to CP_UTF8 with flags=0. A negative
// source length includes the terminator, an explicit length preserves embedded
// NULs. Copy as bytes so even a misaligned WCHAR destination is safe.
unsafe fn return_conversion<T: Copy>(units: &[T], dst: *mut T, cap: i32) -> i32 {
    if units.len() > i32::MAX as usize || (cap != 0 && units.len() > cap as usize) {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if cap != 0 {
        if !guest_span(dst, units.len(), true) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        ptr::copy_nonoverlapping(
            units.as_ptr().cast::<u8>(),
            dst.cast::<u8>(),
            std::mem::size_of_val(units),
        );
    }
    units.len() as i32
}

fn conversion_params<S, D>(src: *const S, len: i32, dst: *mut D, cap: i32) -> bool {
    if src.is_null()
        || len == 0
        || cap < 0
        || (cap != 0 && (dst.is_null() || ptr::eq(src, dst.cast())))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

// Keep the existing per-payload BER limit in bytes for both encodings.
unsafe fn conversion_len<T: Copy + Default + Eq>(src: *const T, len: i32) -> Option<usize> {
    if len < 0 {
        return terminated_len(src, MAX_BER_LEN, |c| c == T::default())?.checked_add(1);
    }
    let count = len as usize;
    (count <= MAX_BER_LEN / std::mem::size_of::<T>() && guest_span(src, count, false))
        .then_some(count)
}

pub unsafe extern "win64" fn LdapUTF8ToUnicode(
    src: LPCSTR,
    len: i32,
    dst: LPWSTR,
    cap: i32,
) -> i32 {
    if !conversion_params(src, len, dst, cap) {
        return 0;
    }
    let Some(size) = conversion_len(src, len) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let bytes = std::slice::from_raw_parts(src, size);
    let units: Vec<u16> = String::from_utf8_lossy(bytes).encode_utf16().collect();
    return_conversion(&units, dst, cap)
}

pub unsafe extern "win64" fn LdapUnicodeToUTF8(
    src: LPCWSTR,
    len: i32,
    dst: LPSTR,
    cap: i32,
) -> i32 {
    if !conversion_params(src, len, dst, cap) {
        return 0;
    }
    let Some(size) = conversion_len(src, len) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let units = (0..size).map(|i| src.add(i).read_unaligned());
    let text: String = char::decode_utf16(units)
        .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    return_conversion(text.as_bytes(), dst, cap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn local_wine_aliases_share_the_original_addresses() {
        let dll = "wldap32.dll";
        for &(ordinal, name) in ORDINALS {
            let ptr = crate::lookup(dll, name).expect("registered WinLDAP export");
            assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(ptr), "{name}");
        }
        for &(alias, ansi) in &[
            (22, 117),
            (30, 132),
            (31, 232),
            (32, 126),
            (33, 166),
            (35, 141),
            (37, 96),
            (38, 223),
            (39, 121),
            (50, 207),
            (60, 215),
            (89, 90),
            (92, 93),
            (129, 130),
            (143, 144),
            (197, 119),
            (200, 146),
            (211, 212),
            (220, 221),
        ] {
            assert_eq!(
                crate::lookup_ordinal(dll, alias),
                crate::lookup_ordinal(dll, ansi)
            );
        }
    }

    #[test]
    fn local_ldap_error_strings_and_mapping() {
        unsafe {
            crate::teb::set_last_error(0x1234);
            for (code, win32) in [
                (0, 0),
                (3, 1460),
                (0x0b, 1816),
                (0x10, 87),
                (0x2f, 8341),
                (0x3c, 8261),
                (0x3d, 8262),
                (0x46, 122),
                (0x51, 58),
                (0x55, 1053),
                (0x5b, 1225),
                (0x5e, 234),
                (u32::MAX, 8341),
            ] {
                assert_eq!(LdapMapErrorToWin32(code), win32);
            }
            assert_eq!(LdapGetLastError(), 0x1234);
            let saved = ldap_err2stringW(0x61);
            assert_eq!(
                crate::strings::from_wide(saved),
                "Referral hop limit exceeded"
            );
            for code in 0..=0x62 {
                assert_eq!(
                    crate::strings::from_ansi(ldap_err2stringA(code)),
                    crate::strings::from_wide(ldap_err2stringW(code)),
                );
            }
            assert_eq!(saved, ldap_err2stringW(0x61));
            assert_eq!(
                crate::strings::from_ansi(ldap_err2stringA(u32::MAX)),
                "Local Error"
            );
            assert_eq!(crate::strings::from_ansi(ldap_err2stringA(0x0f)), "");
        }
    }

    #[test]
    fn local_utf_lengths_unaligned_embedded_nul_and_errors() {
        unsafe {
            let bytes = "A🦀\0Z".as_bytes();
            let mut wide = [0xccccu16; 7];
            let dst = wide.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            assert_eq!(LdapUTF8ToUnicode(bytes.as_ptr(), -1, ptr::null_mut(), 0), 4);
            assert_eq!(LdapUTF8ToUnicode(bytes.as_ptr(), 7, ptr::null_mut(), 0), 5);
            assert_eq!(LdapUTF8ToUnicode(bytes.as_ptr(), 7, dst, 4), 0);
            assert_eq!(LdapGetLastError(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(wide, [0xcccc; 7]);
            assert_eq!(LdapUTF8ToUnicode(bytes.as_ptr(), 7, dst, 5), 5);
            assert_eq!(dst.add(5).read_unaligned(), 0xcccc);
            let mut result = [0xccu8; 8];
            assert_eq!(LdapUnicodeToUTF8(dst, -1, ptr::null_mut(), 0), 6);
            assert_eq!(LdapUnicodeToUTF8(dst, 5, result.as_mut_ptr(), 6), 0);
            assert_eq!(LdapGetLastError(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(LdapUnicodeToUTF8(dst, 5, result.as_mut_ptr(), 7), 7);
            assert_eq!(&result[..7], bytes);
            assert_eq!(result[7], 0xcc);
            assert_eq!(LdapUTF8ToUnicode(bytes.as_ptr(), 0, dst, 1), 0);
            assert_eq!(LdapGetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(LdapUnicodeToUTF8(dst, 1, ptr::null_mut(), 4), 0);
            assert_eq!(LdapGetLastError(), err::ERROR_INVALID_PARAMETER);
            dst.write_unaligned(0xd800);
            assert_eq!(LdapUnicodeToUTF8(dst, 1, result.as_mut_ptr(), 3), 3);
            assert_eq!(&result[..3], "\u{fffd}".as_bytes());
            assert_eq!(LdapUTF8ToUnicode([0xff].as_ptr(), 1, dst, 1), 1);
            assert_eq!(dst.read_unaligned(), 0xfffd);
        }
    }

    #[test]
    fn local_guest_lengths_reject_overflow_and_undersized_allocations() {
        unsafe {
            let a = c"A".as_ptr().cast();
            let w = [65u16, 0];
            assert_eq!(
                ldap_escape_filter_elementA(a, u32::MAX - 1, ptr::null_mut(), 0),
                LDAP_PARAM_ERROR
            );
            assert_eq!(LdapUTF8ToUnicode(a, i32::MAX, ptr::null_mut(), 0), 0);
            assert_eq!(LdapGetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                LdapUnicodeToUTF8(w.as_ptr(), i32::MAX, ptr::null_mut(), 0),
                0
            );
            assert_eq!(LdapGetLastError(), err::ERROR_INVALID_PARAMETER);
            let overflow = (usize::MAX - 2) as *const u8;
            assert_eq!(
                ldap_escape_filter_elementA(overflow, 4, ptr::null_mut(), 0),
                LDAP_PARAM_ERROR
            );
            assert_eq!(ldap_count_values_len(overflow.cast()), 0);
            assert!(ber_bvdup(overflow.cast()).is_null());

            let small = crate::heap::alloc(1, false).cast::<u8>();
            assert!(!small.is_null());
            small.write(b'X');
            assert_eq!(LdapUTF8ToUnicode(small, 1, ptr::null_mut(), 0), 1);
            assert_eq!(LdapUTF8ToUnicode(small, 2, ptr::null_mut(), 0), 0);
            assert_eq!(LdapUTF8ToUnicode(small, -1, ptr::null_mut(), 0), 0);
            assert_eq!(LdapUnicodeToUTF8(w.as_ptr(), -1, small, 2), 0);
            assert_eq!(
                ldap_escape_filter_elementA(a, 1, small, 2),
                LDAP_PARAM_ERROR
            );
            assert_eq!(small.read(), b'X');
            crate::heap::free(small.cast());

            let list = crate::heap::alloc(std::mem::size_of::<usize>(), false).cast::<LPSTR>();
            assert!(!list.is_null());
            list.write_unaligned(a.cast_mut());
            assert_eq!(ldap_count_valuesA(list), 0);
            let writer = ber_alloc_t(1);
            assert_eq!(format_ber(true, writer, c"v", &[list as u64]), -1);
            assert_eq!(format_ber(true, writer, c"V", &[list as u64]), -1);
            ber_free(writer, 1);
            crate::heap::free(list.cast());
        }
    }

    #[test]
    fn local_guard_page_terminators_and_unaligned_vector_slots() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(
                ptr::null_mut(),
                2 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(base, libc::MAP_FAILED);
            let guard = base.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(guard.cast(), page, libc::PROT_NONE), 0);
            let last = guard.sub(1);
            last.write(b'A');
            assert_eq!(ldap_escape_filter_elementA(last, 1, ptr::null_mut(), 0), 2);
            assert_eq!(
                ldap_escape_filter_elementA(last, 2, ptr::null_mut(), 0),
                LDAP_PARAM_ERROR
            );
            assert_eq!(LdapUTF8ToUnicode(last, -1, ptr::null_mut(), 0), 0);
            assert_eq!(LdapUTF8ToUnicode(c"B".as_ptr().cast(), 1, last.cast(), 1), 0);
            assert_eq!(LdapUnicodeToUTF8([66u16, 0].as_ptr(), -1, last, 2), 0);
            assert_eq!(last.read(), b'A');
            assert_eq!(LdapUnicodeToUTF8(last.cast(), 1, ptr::null_mut(), 0), 0);
            let bv = BerVal {
                bv_len: 2,
                bv_val: last,
            };
            assert!(ber_bvdup(&bv).is_null());
            let writer = ber_alloc_t(1);
            assert_eq!(format_ber(true, writer, c"o", &[last as u64, 2]), -1);
            assert_eq!(format_ber(true, writer, c"X", &[last as u64, 9]), -1);
            assert_eq!(format_ber(true, writer, c"s", &[last as u64]), -1);

            // The first slot fits. The next, misaligned slot crosses the guard.
            let slot = guard.sub(9).cast::<LPSTR>();
            slot.write_unaligned(c"kept".as_ptr().cast_mut().cast());
            assert_eq!(ldap_count_valuesA(slot), 0);
            assert_eq!(format_ber(true, writer, c"v", &[slot as u64]), -1);
            let list = slot.sub(1);
            list.write_unaligned(slot.read_unaligned());
            slot.write_unaligned(ptr::null_mut());
            assert_eq!(ldap_count_valuesA(list), 1);
            assert_eq!(format_ber(true, writer, c"v", &[list as u64]), 0);
            ber_free(writer, 1);
            assert_eq!(libc::munmap(base, 2 * page), 0);
        }
    }

    #[test]
    fn local_filter_binary_size_and_syntax() {
        unsafe {
            let raw = b"Az4.*()\0\xff\\";
            let expected = b"Az4\\2E\\2A\\28\\29\\00\\FF\\5C\0";
            let len = raw.len() as u32;
            let needed = expected.len() as u32;
            let mut bytes = [0xcc; 32];
            assert_eq!(
                ldap_escape_filter_elementA(raw.as_ptr(), len, ptr::null_mut(), 0),
                needed
            );
            assert_eq!(
                ldap_escape_filter_elementA(raw.as_ptr(), len, bytes.as_mut_ptr(), needed - 1),
                LDAP_PARAM_ERROR
            );
            assert_eq!(bytes, [0xcc; 32]);
            assert_eq!(
                ldap_escape_filter_elementA(raw.as_ptr(), len, bytes.as_mut_ptr(), needed),
                LDAP_SUCCESS
            );
            assert_eq!(&bytes[..expected.len()], expected);
            assert_eq!(bytes[expected.len()], 0xcc);
            assert_eq!(
                ldap_escape_filter_elementW(raw.as_ptr(), len, ptr::null_mut(), 0),
                needed
            );
            let mut w = [0xcccc; 32];
            assert_eq!(
                ldap_escape_filter_elementW(raw.as_ptr(), len, w.as_mut_ptr(), 64),
                LDAP_PARAM_ERROR
            );
            assert_eq!(w, [0xcccc; 32]);
            assert_eq!(
                ldap_escape_filter_elementA(ptr::null(), 1, bytes.as_mut_ptr(), 32),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_escape_filter_elementA(raw.as_ptr(), u32::MAX, ptr::null_mut(), 0),
                LDAP_PARAM_ERROR
            );
            // No connection or directory lookup is needed to check syntax.
            assert_eq!(ldap_check_filterA(0, b"(x=y)\0".as_ptr()), LDAP_PARAM_ERROR);
            assert_eq!(ldap_check_filterA(1, b"(x=\\2A)\0".as_ptr()), LDAP_SUCCESS);
            let bad = crate::strings::to_wide_z("(x=\\2)");
            assert_eq!(ldap_check_filterW(1, bad.as_ptr()), LDAP_FILTER_ERROR);
            assert_eq!(check_filter("(|(a=b)(c=d)"), LDAP_FILTER_ERROR);
            assert_eq!(check_filter(&"(".repeat(256)), LDAP_FILTER_ERROR);
        }
    }

    #[test]
    fn local_distinguished_names_escapes_domains_and_ownership() {
        unsafe {
            let text = b"CN=\"Doe, Jane\"+UID=A\\2bb, OU=R&D;DC=Example,dc=org\0";
            let values = ldap_explode_dnA(text.as_ptr(), 0);
            assert!(!values.is_null());
            assert_eq!(ldap_count_valuesA(values), 4);
            assert_eq!(
                crate::strings::from_ansi(values.read_unaligned()),
                r"CN=Doe\2C Jane+UID=A\2Bb"
            );
            assert_eq!(
                crate::strings::from_ansi(values.add(1).read_unaligned()),
                "OU=R&D"
            );
            assert!(values.add(4).read_unaligned().is_null());
            assert_eq!(ldap_value_freeA(values), LDAP_SUCCESS);
            let name = ldap_dn2ufnA(text.as_ptr());
            assert_eq!(
                crate::strings::from_ansi(name),
                r"Doe\2C Jane + A\2Bb, R&D, Example.org"
            );
            ldap_memfreeA(name);

            let input = crate::strings::to_wide_z("cn=Zoë\\ ,o=#01ab,C=DE");
            let mut storage = [0u16; 32];
            let unaligned = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            for (i, ch) in input.iter().enumerate() {
                unaligned.add(i).write_unaligned(*ch);
            }
            let wide = ldap_explode_dnW(unaligned, 1);
            assert_eq!(ldap_count_valuesW(wide), 3);
            assert_eq!(
                crate::strings::from_wide(wide.read_unaligned()),
                r"Zo\C3\AB\20"
            );
            assert_eq!(
                crate::strings::from_wide(wide.add(1).read_unaligned()),
                "#01AB"
            );
            assert_eq!(ldap_value_freeW(wide), LDAP_SUCCESS);
            let name = ldap_dn2ufnW(unaligned);
            assert_eq!(crate::strings::from_wide(name), r"Zo\C3\AB\20, #01AB, DE");
            ldap_memfreeW(name);

            let empty = ldap_explode_dnA(b"\0".as_ptr(), 1);
            assert!(!empty.is_null());
            assert_eq!(ldap_count_valuesA(empty), 0);
            ldap_value_freeA(empty);
            assert_eq!(ldap_count_valuesW(ptr::null()), 0);
            assert_eq!(ldap_value_freeW(ptr::null_mut()), LDAP_SUCCESS);
            assert!(ldap_dn2ufnW(ptr::null()).is_null());
            let typed = dn::explode(r"cn;lang-en=Lee+sn;lang-fr=Deux,2.5.4.3=\0A", false).unwrap();
            assert_eq!(typed, ["cn=Lee+sn=Deux", r"2.5.4.3=\0A"]);
            assert!(dn::to_ufn(r"cn=\FF,dc=example").is_none());
            assert!(dn::to_ufn("dc=x,dc=").is_none());
            assert!(dn::to_ufn(r"dc=\00,dc=example").is_none());
            assert!(dn::to_ufn("dc=光,dc=example").is_none());
            assert_eq!(dn::to_ufn(r"dc=a\,b,dc=org").as_deref(), Some("a,b.org"));
            assert_eq!(dn::to_ufn("cn=A,dc=x,ou=B").as_deref(), Some("A, x, B"));
            for bad in [
                "cn=a,",
                "cn=a+",
                "cn=a,,ou=x",
                "cn=\\4",
                "cn=\"oops",
                "sn=#f",
                "bad",
            ] {
                assert!(
                    ldap_explode_dnW(crate::strings::to_wide_z(bad).as_ptr(), 1).is_null(),
                    "{bad}"
                );
            }
        }
    }

    #[test]
    fn local_ufn_defaults_fallback_and_unaligned_destination() {
        unsafe {
            let mut storage = [0usize; 2];
            let out = storage.as_mut_ptr().cast::<u8>().add(1).cast::<LPWSTR>();
            let ufn = crate::strings::to_wide_z("Lee, Design, Example, US");
            assert_eq!(ldap_ufn2dnW(ufn.as_ptr(), out), LDAP_SUCCESS);
            let dn = out.read_unaligned();
            assert_eq!(
                crate::strings::from_wide(dn),
                "CN=Lee,OU=Design,O=Example,C=US"
            );
            ldap_memfreeW(dn);
            assert_eq!(ldap_ufn2dnW(ptr::null(), out), LDAP_SUCCESS);
            assert!(out.read_unaligned().is_null());
            let broken = b"cn=unfinished\\\0";
            let mut copy = ptr::null_mut();
            assert_eq!(ldap_ufn2dnA(broken.as_ptr(), &mut copy), LDAP_SUCCESS);
            assert_ne!(copy.cast_const(), broken.as_ptr());
            assert_eq!(crate::strings::from_ansi(copy), "cn=unfinished\\");
            ldap_memfreeA(copy);
            assert_eq!(
                ldap_ufn2dnA(broken.as_ptr(), ptr::null_mut()),
                LDAP_PARAM_ERROR
            );
        }
    }

    #[test]
    fn local_control_ownership_and_null_terminators() {
        unsafe fn control<T>(oid: *mut T) -> *mut LdapControl<T> {
            let p = crate::heap::alloc(std::mem::size_of::<LdapControl<T>>(), true)
                .cast::<LdapControl<T>>();
            assert!(!p.is_null());
            p.write_unaligned(LdapControl {
                oid,
                value: BerVal {
                    bv_len: 3,
                    bv_val: alloc_heap_bytes(&[0, 1, 255]),
                },
                critical: 1,
            });
            p
        }
        unsafe {
            let a = control(alloc_heap_cstr("1.2.3"));
            assert_eq!(ldap_control_freeA(a), LDAP_SUCCESS);
            let list = crate::heap::alloc(3 * std::mem::size_of::<usize>(), true)
                .cast::<*mut LdapControl<u16>>();
            assert!(!list.is_null());
            list.write_unaligned(control(alloc_heap_wstr("1.2.3.4")));
            list.add(1)
                .write_unaligned(control(alloc_heap_wstr("1.2.3.5")));
            list.add(2).write_unaligned(ptr::null_mut());
            assert_eq!(ldap_free_controlsW(list), LDAP_SUCCESS);
            assert_eq!(ldap_control_freeW(ptr::null_mut()), LDAP_SUCCESS);
            assert_eq!(ldap_controls_freeA(ptr::null_mut()), LDAP_SUCCESS);
            assert_eq!(ldap_free_controlsA(ptr::null_mut()), LDAP_SUCCESS);
        }
    }

    #[test]
    fn local_berval_unaligned_deep_copy_and_vector_release() {
        unsafe {
            let mut data = [1, 0, 255, 3];
            let mut header = [0usize; 3];
            let src = header.as_mut_ptr().cast::<u8>().add(1).cast::<BerVal>();
            src.write_unaligned(BerVal {
                bv_len: 4,
                bv_val: data.as_mut_ptr(),
            });
            let copy = ber_bvdup(src);
            assert!(!copy.is_null());
            data.fill(0);
            assert_eq!(berval_bytes(copy), Some(&[1, 0, 255, 3][..]));
            assert_eq!(copy.read_unaligned().bv_val, copy.add(1).cast::<u8>());
            assert_eq!(copy.read_unaligned().bv_val.add(4).read(), 0);

            let mut storage = [0usize; 4];
            let list = storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<*mut BerVal>();
            list.write_unaligned(src);
            list.add(1).write_unaligned(copy);
            list.add(2).write_unaligned(ptr::null_mut());
            assert_eq!(ldap_count_values_len(list), 2);
            assert_eq!(ldap_count_values_len(ptr::null()), 0);
            let owned = alloc_values([copy, src].into_iter(), |value| ber_bvdup(value));
            assert_eq!(ldap_count_values_len(owned), 2);
            ber_bvfree(copy);
            assert_eq!(
                berval_bytes(owned.read_unaligned()),
                Some(&[1, 0, 255, 3][..])
            );
            ber_bvecfree(owned);
            src.write_unaligned(BerVal {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            });
            let empty = ber_bvdup(src);
            assert_eq!(berval_bytes(empty), Some(&[][..]));
            ber_bvfree(empty);
            src.write_unaligned(BerVal {
                bv_len: 1,
                bv_val: ptr::null_mut(),
            });
            assert!(ber_bvdup(src).is_null());
            src.write_unaligned(BerVal {
                bv_len: u32::MAX,
                bv_val: data.as_mut_ptr(),
            });
            assert!(ber_bvdup(src).is_null());
            assert!(ber_bvdup(ptr::null()).is_null());
            ber_bvfree(ptr::null_mut());
            ber_bvecfree(ptr::null_mut());
        }
    }

    // Exercise the runtime's homed Win64 qword slots, including unaligned
    // storage and arguments after the fourth register slot.
    unsafe fn format_ber(encode: bool, ber: usize, fmt: &std::ffi::CStr, args: &[u64]) -> i32 {
        let mut storage = vec![0u64; args.len() + 3];
        let slots = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u64>();
        slots.write_unaligned(ber as u64);
        slots.add(1).write_unaligned(fmt.as_ptr() as u64);
        for (i, &value) in args.iter().enumerate() {
            slots.add(i + 2).write_unaligned(value);
        }
        if encode {
            ber_printf_impl(slots)
        } else {
            ber_scanf_impl(slots)
        }
    }

    unsafe fn reader_for(bytes: &[u8]) -> usize {
        let value = BerVal {
            bv_len: bytes.len() as u32,
            bv_val: bytes.as_ptr().cast_mut(),
        };
        let reader = ber_init(&value);
        assert_ne!(reader, 0);
        reader
    }

    fn slot<T>(p: &mut T) -> u64 {
        ptr::from_mut(p) as u64
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn local_ber_arm64_thunk_register_and_stack_slots() {
        unsafe {
            let writer = ber_alloc_t(1);
            let fmt = c"{iiii}".as_ptr() as u64;
            assert_eq!(
                ber_printf(writer as u64, fmt, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0),
                0
            );
            let mut value = ptr::null_mut();
            assert_eq!(ber_flatten(writer, &mut value), 0);
            let reader = ber_init(value);
            ber_bvfree(value);
            ber_free(writer, 1);
            let mut out = [0u32; 4];
            let p = out.as_mut_ptr();
            assert_eq!(
                ber_scanf(
                    reader as u64,
                    fmt,
                    p as u64,
                    p.add(1) as u64,
                    p.add(2) as u64,
                    p.add(3) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ),
                0
            );
            assert_eq!(out, [1, 2, 3, 4]);
            ber_free(reader, 1);
        }
    }

    #[test]
    fn local_ber_native_signed_integer_and_cross_call_frames() {
        // Native fixture in Wine 12.0-rc2 dlls/wldap32/tests/ber.c,
        // Copyright 2021 Hans Leidekker for CodeWeavers, LGPL-2.1-or-later.
        unsafe {
            assert_eq!(ber_alloc_t(0), 0);
            assert_eq!(ber_alloc_t(2), 0);
            let writer = ber_alloc_t(1);
            assert_ne!(writer, 0);
            assert_eq!(format_ber(true, writer, c"{i", &[u64::MAX]), 0);
            let mut storage = [0usize; 2];
            let out = storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<*mut BerVal>();
            assert_eq!(ber_flatten(writer, out), -1);
            assert!(out.read_unaligned().is_null());
            assert_eq!(format_ber(true, writer, c"]", &[]), -1);
            assert_eq!(format_ber(true, writer, c"}?", &[]), -1);
            assert_eq!(format_ber(true, writer, c"}", &[]), 0);
            assert_eq!(ber_flatten(writer, out), 0);
            ber_free(writer, 1);
            let value = out.read_unaligned();
            let expected = b"\x30\x84\x00\x00\x00\x06\x02\x04\xff\xff\xff\xff";
            assert_eq!(berval_bytes(value), Some(&expected[..]));
            let reader = ber_init(value);
            ber_bvfree(value);
            assert_ne!(reader, 0);
            let mut data = [0xccccccccu32; 2];
            let integer = data.as_mut_ptr().cast::<u8>().add(1).cast::<i32>();
            assert_eq!(format_ber(false, reader, c"{i}", &[integer as u64]), 0);
            assert_eq!(integer.read_unaligned(), -1);
            assert_eq!(data[0] & 255, 0xcc);
            assert_eq!(data[1] >> 8, 0xcccccc);
            assert_eq!(ber_peek_tag(reader, &mut 0), ber::ERROR);
            ber_free(reader, 1);
        }
    }

    #[test]
    fn local_ber_tags_cookie_and_nested_boundaries() {
        unsafe {
            let bytes = [0x30, 9, 2, 1, 127, 0x9f, 0x81, 1, 2, b'D', b'E', 5, 0];
            let mut len_storage = [0xccccccccu32; 2];
            let len = len_storage.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let mut storage = [0usize; 2];
            let cookie = storage.as_mut_ptr().cast::<u8>().add(1).cast::<LPSTR>();
            let reader = reader_for(&bytes);
            assert_eq!(ber_peek_tag(reader, len), TAG_SEQUENCE as u32);
            assert_eq!(len.read_unaligned(), 9);
            assert_eq!(ber_first_element(reader, len, cookie), 2);
            assert_eq!(len.read_unaligned(), 1);
            let end = cookie.read_unaligned();
            assert!(!end.is_null());
            assert_eq!(ber_next_element(reader, len, end), 2);
            assert_eq!(ber_next_element(reader, len, ptr::null_mut()), ber::ERROR);
            let mut number = 0i32;
            assert_eq!(format_ber(false, reader, c"i", &[slot(&mut number)]), 0);
            assert_eq!(number, 127);
            assert_eq!(ber_next_element(reader, len, end), 0x9f8101);
            assert_eq!(len.read_unaligned(), 2);
            let mut tag = 0u32;
            let mut raw = ptr::null_mut::<BerVal>();
            assert_eq!(
                format_ber(false, reader, c"tO", &[slot(&mut tag), slot(&mut raw)]),
                0
            );
            assert_eq!(tag, 0x9f8101);
            assert_eq!(berval_bytes(raw), Some(&b"DE"[..]));
            ber_bvfree(raw);
            assert_eq!(ber_next_element(reader, len, end), ber::ERROR);
            assert_eq!(ber_peek_tag(reader, len), 5);
            assert_eq!(len.read_unaligned(), 0);
            assert_eq!(format_ber(false, reader, c"n", &[]), 0);
            assert_eq!(ber_peek_tag(reader, len), ber::ERROR);
            ber_free(reader, 1);

            let reader = reader_for(&bytes);
            assert_eq!(ber_skip_tag(reader, len), TAG_SEQUENCE as u32);
            assert_eq!(len.read_unaligned(), 9);
            assert_eq!(ber_peek_tag(reader, len), 2);
            assert_eq!(len.read_unaligned(), 1);
            assert_eq!(len_storage[1] >> 8, 0xcccccc);
            ber_free(reader, 1);

            let reader = reader_for(&[0x30, 2, 4, 1, b'X']);
            assert_eq!(ber_first_element(reader, len, cookie), ber::ERROR);
            assert!(cookie.read_unaligned().is_null());
            assert_eq!(format_ber(false, reader, c"{x}", &[]), -1);
            assert_eq!(ber_peek_tag(reader, len), TAG_SEQUENCE as u32);
            ber_free(reader, 1);
        }
    }

    #[test]
    fn local_ber_mixed_strings_bit_counts_and_tag_override() {
        unsafe {
            let writer = ber_alloc_t(1);
            assert_eq!(format_ber(true, writer, c"{bet", &[1, 17, 0x9f33]), 0);
            let binary = b"ab\0cd";
            let text = c"café";
            let bits = [0u8, 0xff];
            assert_eq!(
                format_ber(
                    true,
                    writer,
                    c"onsX}",
                    &[
                        binary.as_ptr() as u64,
                        5,
                        text.as_ptr() as u64,
                        bits.as_ptr() as u64,
                        9,
                    ]
                ),
                0
            );
            let mut encoded = ptr::null_mut();
            assert_eq!(ber_flatten(writer, &mut encoded), 0);
            let reader = ber_init(encoded);
            ber_bvfree(encoded);
            ber_free(writer, 1);

            let (mut truth, mut number, mut tag) = (0u32, 0i32, 0u32);
            let mut value = ptr::null_mut::<BerVal>();
            assert_eq!(
                format_ber(
                    false,
                    reader,
                    c"{betOn",
                    &[
                        slot(&mut truth),
                        slot(&mut number),
                        slot(&mut tag),
                        slot(&mut value),
                    ]
                ),
                0
            );
            assert_ne!(truth, 0);
            assert_eq!(number, 17);
            assert_eq!(tag, 0x9f33);
            assert_eq!(berval_bytes(value), Some(&binary[..]));
            ber_bvfree(value);
            let mut name = ptr::null_mut::<u8>();
            let mut raw = ptr::null_mut::<u8>();
            let mut count = 0u32;
            assert_eq!(
                format_ber(
                    false,
                    reader,
                    c"aB}",
                    &[slot(&mut name), slot(&mut raw), slot(&mut count),]
                ),
                0
            );
            ber_free(reader, 1);
            assert_eq!(crate::strings::from_ansi(name), "café");
            assert_eq!(count, 9);
            assert_eq!(std::slice::from_raw_parts(raw, 2), &[0, 0x80]);
            ldap_memfreeA(name);
            ldap_memfreeA(raw);
        }
    }

    #[test]
    fn local_ber_string_and_binary_vectors() {
        unsafe {
            let strings = [c"one".as_ptr(), c"two".as_ptr(), ptr::null()];
            let a = BerVal {
                bv_len: 3,
                bv_val: b"x\0y".as_ptr().cast_mut(),
            };
            let b = BerVal {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            let binary = [ptr::from_ref(&a), ptr::from_ref(&b), ptr::null()];
            let writer = ber_alloc_t(1);
            assert_eq!(
                format_ber(
                    true,
                    writer,
                    c"[{v}{V}{}]",
                    &[strings.as_ptr() as u64, binary.as_ptr() as u64,]
                ),
                0
            );
            let mut value = ptr::null_mut();
            assert_eq!(ber_flatten(writer, &mut value), 0);
            let reader = ber_init(value);
            ber_free(writer, 1);
            ber_bvfree(value);

            let mut text = ptr::null_mut::<LPSTR>();
            let mut raw = ptr::null_mut::<*mut BerVal>();
            let mut empty = ptr::dangling_mut::<*mut BerVal>();
            assert_eq!(
                format_ber(
                    false,
                    reader,
                    c"[vVV]",
                    &[slot(&mut text), slot(&mut raw), slot(&mut empty),]
                ),
                0
            );
            ber_free(reader, 1);
            assert_eq!(ldap_count_valuesA(text), 2);
            assert_eq!(crate::strings::from_ansi(text.read_unaligned()), "one");
            assert_eq!(
                crate::strings::from_ansi(text.add(1).read_unaligned()),
                "two"
            );
            assert_eq!(ldap_count_values_len(raw), 2);
            assert_eq!(berval_bytes(raw.read_unaligned()), Some(&b"x\0y"[..]));
            assert_eq!(berval_bytes(raw.add(1).read_unaligned()), Some(&[][..]));
            assert!(empty.is_null());
            ldap_value_freeA(text);
            ber_bvecfree(raw);

            let reader = reader_for(b"\x30\x03\x04\x01z");
            text = ptr::null_mut();
            assert_eq!(format_ber(false, reader, c"{v}", &[slot(&mut text)]), 0);
            assert_eq!(ldap_count_valuesA(text), 1);
            ldap_value_freeA(text);
            ber_free(reader, 1);
        }
    }

    #[test]
    fn local_ber_malformed_inputs_do_not_publish_allocations_or_advance() {
        unsafe {
            assert_eq!(ber_init(ptr::null()), 0);
            assert_eq!(ber_flatten(0, ptr::null_mut()), -1);
            assert_eq!(ber_peek_tag(0, ptr::null_mut()), ber::ERROR);
            ber_free(0, 0);
            for data in [
                &b""[..],
                b"\x02",
                b"\x02\x80",
                b"\x04\x82\x01",
                b"\x04\x02x",
                b"\x1f\x81",
                b"\x1f\x81\x81\x81\x01\x00",
                b"\x30\x85\0\0\0\0\0",
            ] {
                let reader = reader_for(data);
                let mut len = 0xabcdef01u32;
                assert_eq!(ber_peek_tag(reader, &mut len), ber::ERROR);
                assert_eq!(ber_skip_tag(reader, &mut len), ber::ERROR);
                assert_eq!(len, 0xabcdef01);
                ber_free(reader, 1);
            }
            let reader = reader_for(b"\x30\x06\x04\x01x\x02\x01\x03");
            let mut text = ptr::dangling_mut::<u8>();
            assert_eq!(format_ber(false, reader, c"{an}", &[slot(&mut text)]), -1);
            assert_eq!(text, ptr::dangling_mut::<u8>());
            let mut integer = -1i32;
            assert_eq!(
                format_ber(
                    false,
                    reader,
                    c"{ai}",
                    &[slot(&mut text), slot(&mut integer),]
                ),
                0
            );
            assert_eq!(integer, 3);
            assert_eq!(crate::strings::from_ansi(text), "x");
            ldap_memfreeA(text);
            ber_free(reader, 1);
            for (bytes, format) in [
                (&b"\x02\x05\x00\x80\0\0\0"[..], c"i"),
                (b"\x04\x03a\0b", c"a"),
                (b"\x30\0", c"O"),
                (b"\x03\x01\x08", c"B"),
                (b"\x03\x01\x01", c"B"),
            ] {
                let reader = reader_for(bytes);
                let mut guard = u64::MAX;
                assert_eq!(
                    format_ber(false, reader, format, &[slot(&mut guard), 0]),
                    -1
                );
                assert_eq!(guard, u64::MAX);
                assert_eq!(format_ber(false, reader, c"x", &[]), 0);
                ber_free(reader, 1);
            }
        }
    }

    #[test]
    fn local_ber_integer_and_length_boundaries() {
        unsafe {
            let nums = [
                i32::MIN,
                -129,
                -128,
                -1,
                0,
                1,
                127,
                128,
                255,
                256,
                32767,
                32768,
                i32::MAX,
            ];
            let writer = ber_alloc_t(1);
            for &i in &nums {
                assert_eq!(format_ber(true, writer, c"i", &[i as u64]), 0);
            }
            let sizes = [0usize, 1, 127, 128, 255, 256, 65535, 65536];
            let bytes = vec![0x56u8; 65536];
            for &n in &sizes {
                let addr = if n == 0 { 0 } else { bytes.as_ptr() as u64 };
                assert_eq!(format_ber(true, writer, c"o", &[addr, n as u64]), 0);
            }
            assert_eq!(format_ber(true, writer, c"o", &[0, 1]), -1);
            assert_eq!(
                format_ber(
                    true,
                    writer,
                    c"o",
                    &[bytes.as_ptr() as u64, u32::MAX as u64]
                ),
                -1
            );
            let mut value = ptr::null_mut();
            assert_eq!(ber_flatten(writer, &mut value), 0);
            let reader = ber_init(value);
            ber_free(writer, 1);
            ber_bvfree(value);
            for &expected in &nums {
                let mut actual = 0i32;
                assert_eq!(format_ber(false, reader, c"i", &[slot(&mut actual)]), 0);
                assert_eq!(actual, expected);
            }
            for &n in &sizes {
                let mut size = u32::MAX;
                assert_eq!(ber_peek_tag(reader, &mut size), TAG_OCTET_STRING as u32);
                assert_eq!(size as usize, n);
                let mut raw = ptr::null_mut::<BerVal>();
                assert_eq!(format_ber(false, reader, c"O", &[slot(&mut raw)]), 0);
                assert_eq!(berval_bytes(raw), Some(&bytes[..n]));
                ber_bvfree(raw);
            }
            assert_eq!(ber_peek_tag(reader, &mut 0), ber::ERROR);
            ber_free(reader, 1);
        }
    }

    fn build_ldap_result(msg_id: i64, op_tag: u8, result_code: i64) -> Vec<u8> {
        let mut res = ber_enumerated(result_code);
        res.extend_from_slice(&ber_octet_string(b"")); // matchedDN
        res.extend_from_slice(&ber_octet_string(b"")); // diagnosticMessage
        let mut msg = ber_integer(msg_id);
        msg.extend_from_slice(&ber_tlv(op_tag, &res));
        ber_tlv(TAG_SEQUENCE, &msg)
    }

    fn build_search_entry(msg_id: i64, dn: &str, attrs: &[(&str, &[&[u8]])]) -> Vec<u8> {
        let mut attrs_body = Vec::new();
        for &(name, vals) in attrs {
            let mut set_body = Vec::new();
            for &v in vals {
                set_body.extend_from_slice(&ber_octet_string(v));
            }
            let mut pa = ber_octet_string(name.as_bytes());
            pa.extend_from_slice(&ber_tlv(TAG_SET, &set_body));
            attrs_body.extend_from_slice(&ber_tlv(TAG_SEQUENCE, &pa));
        }
        let mut entry = ber_octet_string(dn.as_bytes());
        entry.extend_from_slice(&ber_tlv(TAG_SEQUENCE, &attrs_body));
        let mut msg = ber_integer(msg_id);
        msg.extend_from_slice(&ber_tlv(TAG_SEARCH_RESULT_ENTRY, &entry));
        ber_tlv(TAG_SEQUENCE, &msg)
    }

    #[test]
    fn loopback_ldapv3_bind_search_iterate_and_unbind() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));

            // 1) BindRequest
            let raw_bind = read_ber_message_from_stream(&mut sock).unwrap();
            let (seq, _) = ber_decode_one(&raw_bind).unwrap();
            let (id_el, rest) = ber_decode_one(seq.val).unwrap();
            let bind_id = ber_decode_int(id_el.val).unwrap();
            let (op, _) = ber_decode_one(rest).unwrap();
            assert_eq!(op.tag, TAG_BIND_REQUEST);
            let (ver_el, brest) = ber_decode_one(op.val).unwrap();
            assert_eq!(ber_decode_int(ver_el.val).unwrap(), 3);
            let (dn_el, brest2) = ber_decode_one(brest).unwrap();
            assert_eq!(dn_el.val, b"cn=admin,dc=example,dc=com");
            let (pw_el, _) = ber_decode_one(brest2).unwrap();
            assert_eq!(pw_el.tag, 0x80);
            assert_eq!(pw_el.val, b"secret");
            sock.write_all(&build_ldap_result(bind_id, TAG_BIND_RESPONSE, 0))
                .unwrap();

            // 2) SearchRequest
            let raw_search = read_ber_message_from_stream(&mut sock).unwrap();
            let (sseq, _) = ber_decode_one(&raw_search).unwrap();
            let (sid_el, srest) = ber_decode_one(sseq.val).unwrap();
            let search_id = ber_decode_int(sid_el.val).unwrap();
            let (sop, _) = ber_decode_one(srest).unwrap();
            assert_eq!(sop.tag, TAG_SEARCH_REQUEST);

            let large_bio = vec![b'Z'; 320]; // exercises long-form BER length (>127 bytes)
            let e1 = build_search_entry(
                search_id,
                "uid=alice,ou=users,dc=example,dc=com",
                &[
                    ("cn", &[b"Alice"]),
                    ("mail", &[b"alice@example.com", b"a@example.org"]),
                    ("description", &[large_bio.as_slice()]),
                ],
            );
            let e2 = build_search_entry(
                search_id,
                "uid=bob,ou=users,dc=example,dc=com",
                &[("cn", &[b"Bob"])],
            );
            let done = build_ldap_result(search_id, TAG_SEARCH_RESULT_DONE, 0);
            sock.write_all(&e1).unwrap();
            sock.write_all(&e2).unwrap();
            sock.write_all(&done).unwrap();

            // 3) UnbindRequest
            let raw_unbind = read_ber_message_from_stream(&mut sock).unwrap();
            let (useq, _) = ber_decode_one(&raw_unbind).unwrap();
            let (_, urest) = ber_decode_one(useq.val).unwrap();
            let (uop, _) = ber_decode_one(urest).unwrap();
            assert_eq!(uop.tag, TAG_UNBIND_REQUEST);
        });

        unsafe {
            let ld = ldap_initA(b"127.0.0.1\0".as_ptr(), port as u32);
            assert_ne!(ld, 0);

            let version: u32 = 3;
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_PROTOCOL_VERSION, &version as *const u32 as *const c_void),
                LDAP_SUCCESS
            );
            assert_eq!(
                ldap_simple_bind_sA(
                    ld,
                    b"cn=admin,dc=example,dc=com\0".as_ptr(),
                    b"secret\0".as_ptr()
                ),
                LDAP_SUCCESS
            );

            let attrs: [LPCSTR; 3] = [b"cn\0".as_ptr(), b"mail\0".as_ptr(), std::ptr::null()];
            let mut msg: usize = 0;
            assert_eq!(
                ldap_search_sA(
                    ld,
                    b"dc=example,dc=com\0".as_ptr(),
                    2,
                    b"(&(objectClass=person)(cn=A*))\0".as_ptr(),
                    attrs.as_ptr(),
                    0,
                    &mut msg
                ),
                LDAP_SUCCESS
            );
            assert_ne!(msg, 0);

            // Entry 1: Alice
            let e1 = ldap_first_entry(ld, msg);
            assert_ne!(e1, 0);
            let dn1_ptr = ldap_get_dnA(ld, e1);
            assert_eq!(
                crate::strings::from_ansi(dn1_ptr),
                "uid=alice,ou=users,dc=example,dc=com"
            );
            ldap_memfreeA(dn1_ptr);

            let mut ber: usize = 0;
            let a1 = ldap_first_attributeA(ld, e1, &mut ber);
            assert_eq!(crate::strings::from_ansi(a1), "cn");
            ldap_memfreeA(a1);
            let a2 = ldap_next_attributeA(ld, e1, ber);
            assert_eq!(crate::strings::from_ansi(a2), "mail");
            ldap_memfreeA(a2);
            let a3 = ldap_next_attributeA(ld, e1, ber);
            assert_eq!(crate::strings::from_ansi(a3), "description");
            ldap_memfreeA(a3);
            assert!(ldap_next_attributeA(ld, e1, ber).is_null());
            ber_free(ber, 0);

            // Long-form BER attribute value (> 127 bytes) decoded verbatim
            let desc_vals = ldap_get_values_lenA(ld, e1, b"description\0".as_ptr());
            assert!(!desc_vals.is_null());
            let dp0 = std::ptr::read_unaligned(desc_vals.add(0));
            let d0 = std::ptr::read_unaligned(dp0);
            assert_eq!(d0.bv_len, 320);
            assert_eq!(std::slice::from_raw_parts(d0.bv_val, 320), &[b'Z'; 320]);
            assert_eq!(ldap_value_free_len(desc_vals), LDAP_SUCCESS);

            // Values (case-insensitive attribute lookup)
            let vals = ldap_get_values_lenA(ld, e1, b"MAIL\0".as_ptr());
            assert!(!vals.is_null());
            let p0 = std::ptr::read_unaligned(vals.add(0));
            let p1 = std::ptr::read_unaligned(vals.add(1));
            let bv0 = std::ptr::read_unaligned(p0);
            let bv1 = std::ptr::read_unaligned(p1);
            assert!(std::ptr::read_unaligned(vals.add(2)).is_null());
            assert_eq!(
                std::slice::from_raw_parts(bv0.bv_val, bv0.bv_len as usize),
                b"alice@example.com"
            );
            assert_eq!(
                std::slice::from_raw_parts(bv1.bv_val, bv1.bv_len as usize),
                b"a@example.org"
            );
            assert_eq!(ldap_value_free_len(vals), LDAP_SUCCESS);

            // Entry 2: Bob
            let e2 = ldap_next_entry(ld, e1);
            assert_ne!(e2, 0);
            let dn2_ptr = ldap_get_dnA(ld, e2);
            assert_eq!(
                crate::strings::from_ansi(dn2_ptr),
                "uid=bob,ou=users,dc=example,dc=com"
            );
            ldap_memfreeA(dn2_ptr);
            assert_eq!(ldap_next_entry(ld, e2), 0);

            assert_eq!(ldap_msgfree(msg), TAG_SEARCH_RESULT_DONE as u32);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }

        server.join().unwrap();
    }

    struct EnvGuard {
        prev: Option<String>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var("PORT_OFFLINE", v),
                None => std::env::remove_var("PORT_OFFLINE"),
            }
        }
    }

    #[test]
    fn offline_mode_blocks_ldap_connections() {
        let _guard = EnvGuard {
            prev: std::env::var("PORT_OFFLINE").ok(),
        };
        std::env::set_var("PORT_OFFLINE", "1");
        unsafe {
            let ld = ldap_initA(b"127.0.0.1\0".as_ptr(), 389);
            assert_ne!(ld, 0);
            assert_eq!(
                ldap_simple_bind_sA(ld, std::ptr::null(), std::ptr::null()),
                LDAP_SERVER_DOWN
            );
            assert_eq!(
                crate::strings::from_ansi(ldap_err2stringA(LDAP_SERVER_DOWN)),
                "Server Down"
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }
}
