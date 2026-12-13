//! Ownership conversions for WinLDAP's A/W, timeval and control structures.
//! Based on Wine 12.0-rc2 dlls/wldap32/{winldap_private.h,control.c} and
//! include/winldap.h, Copyright 2005 Hans Leidekker. LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1. BER envelope encoding follows RFC 4511 section 4.1.

use super::*;

// Lengths can grow past the input size when encoding a long filter or an
// array containing many pointers to the same guest string.
pub(super) fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), u32> {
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

pub(super) fn push_tlv(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) -> Result<(), u32> {
    out.push(tag);
    ber_push_len(out, bytes.len());
    append(out, bytes)
}

// The runtime's ACP is UTF-8. Validate one terminated input completely before
// converting it. A wide string may start at an odd address.
pub(super) unsafe fn read_text<T: Copy>(s: *const T) -> Result<String, u32> {
    match std::mem::size_of::<T>() {
        1 => {
            Ok(String::from_utf8_lossy(guest_cstr(s.cast()).ok_or(LDAP_PARAM_ERROR)?).into_owned())
        }
        2 => {
            let p = s.cast::<u16>();
            let len = terminated_len(p, MAX_BER_LEN + 2, |u| u == 0).ok_or(LDAP_PARAM_ERROR)?;
            let units = (0..len).map(|i| p.wrapping_add(i).read_unaligned());
            Ok(char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect())
        }
        _ => Err(LDAP_PARAM_ERROR),
    }
}

pub(super) unsafe fn alloc_text<T>(text: &str) -> *mut T {
    match std::mem::size_of::<T>() {
        1 => alloc_heap_cstr(text).cast(),
        2 => alloc_heap_wstr(text).cast(),
        _ => ptr::null_mut(),
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LdapTimeval {
    pub tv_sec: i32,
    pub tv_usec: i32,
}
const _: () = assert!(std::mem::size_of::<LdapTimeval>() == 8);

pub(super) unsafe fn read_timeout(tv: *const LdapTimeval) -> Result<Option<Duration>, u32> {
    if tv.is_null() {
        return Ok(None);
    }
    if !guest_span(tv, 1, false) {
        return Err(LDAP_PARAM_ERROR);
    }
    let LdapTimeval { tv_sec, tv_usec } = tv.read_unaligned();
    if tv_sec < 0 || !(0..1_000_000).contains(&tv_usec) {
        return Err(LDAP_PARAM_ERROR);
    }
    Ok(Some(Duration::new(tv_sec as u64, tv_usec as u32 * 1_000)))
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(super) struct Control {
    pub(super) oid: String,
    pub(super) critical: bool,
    // A present empty OCTET STRING differs from an absent value.
    pub(super) value: Option<Vec<u8>>,
}

pub(super) fn valid_oid(text: &str) -> bool {
    text.contains('.')
        && text.split('.').all(|n| {
            !n.is_empty()
                && (n.len() == 1 || !n.starts_with('0'))
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

pub(super) unsafe fn read_controls<T: Copy>(
    p: *const *mut LdapControl<T>,
) -> Result<Vec<Control>, u32> {
    if p.is_null() {
        return Ok(Vec::new());
    }
    let count = terminated_len(p, MAX_BER_LEN, |v| v.is_null()).ok_or(LDAP_PARAM_ERROR)?;
    let mut result = Vec::new();
    let mut budget = MAX_BER_LEN;
    for i in 0..count {
        let item = p.wrapping_add(i).read_unaligned();
        if !guest_span(item, 1, false) {
            return Err(LDAP_PARAM_ERROR);
        }
        let item = item.read_unaligned();
        let oid = read_text(item.oid)?;
        if !valid_oid(&oid) {
            return Err(LDAP_PARAM_ERROR);
        }
        let len = item.value.bv_len as usize;
        budget = budget
            .checked_sub(std::mem::size_of::<Control>() + oid.len() + len)
            .ok_or(LDAP_PARAM_ERROR)?;
        let value = if len == 0 && item.value.bv_val.is_null() {
            None
        } else {
            Some(
                guest_bytes(item.value.bv_val, len)
                    .ok_or(LDAP_PARAM_ERROR)?
                    .to_vec(),
            )
        };
        result.push(Control {
            oid,
            critical: item.critical != 0,
            value,
        });
    }
    Ok(result)
}

// A NULL server list inherits session controls. A pointer to an empty list
// suppresses them. Unknown critical client controls cannot be ignored.
pub(super) unsafe fn operation_controls<T: Copy>(
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
) -> Result<Option<Vec<Control>>, u32> {
    if read_controls(client)?.iter().any(|c| c.critical) {
        return Err(LDAP_NOT_SUPPORTED);
    }
    (!server.is_null())
        .then(|| read_controls(server))
        .transpose()
}

pub(super) unsafe fn alloc_control<T>(item: &Control) -> *mut LdapControl<T> {
    let bytes = item.value.as_deref();
    if bytes.is_some_and(|b| b.len() > MAX_BER_LEN) {
        return ptr::null_mut();
    }
    let out =
        crate::heap::alloc(std::mem::size_of::<LdapControl<T>>(), true).cast::<LdapControl<T>>();
    if out.is_null() {
        return ptr::null_mut();
    }
    let oid = alloc_text::<T>(&item.oid);
    let data = bytes.map_or(ptr::null_mut(), |b| alloc_heap_bytes(b));
    if oid.is_null() || (bytes.is_some() && data.is_null()) {
        crate::heap::free(oid.cast());
        crate::heap::free(data.cast());
        crate::heap::free(out.cast());
        return ptr::null_mut();
    }
    // Leave the Win64 alignment gaps in the zeroed guest block intact.
    ptr::addr_of_mut!((*out).oid).write_unaligned(oid);
    ptr::addr_of_mut!((*out).value.bv_len).write_unaligned(bytes.map_or(0, |b| b.len() as u32));
    ptr::addr_of_mut!((*out).value.bv_val).write_unaligned(data);
    ptr::addr_of_mut!((*out).critical).write_unaligned(u8::from(item.critical));
    out
}

pub(super) unsafe fn alloc_controls<T>(items: &[Control]) -> *mut *mut LdapControl<T> {
    if items.is_empty() {
        return ptr::null_mut();
    }
    let Some(size) = items
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<*mut LdapControl<T>>()))
    else {
        return ptr::null_mut();
    };
    if size > MAX_BER_LEN {
        return ptr::null_mut();
    }
    let out = crate::heap::alloc(size, false).cast::<*mut LdapControl<T>>();
    if !out.is_null() {
        out.write_unaligned(ptr::null_mut());
        for (i, item) in items.iter().enumerate() {
            let control = alloc_control(item);
            if control.is_null() {
                // Each header owns nested OID and value allocations.
                free_array(out, |p| free_control(p));
                return ptr::null_mut();
            }
            out.add(i).write_unaligned(control);
            out.add(i + 1).write_unaligned(ptr::null_mut());
        }
    }
    out
}

// LDAPMessage.controls [0] is an implicitly tagged SEQUENCE OF Control.
// A false criticality is omitted, as required by LDAP's BER profile.
pub(super) fn encode_controls(controls: &[Control]) -> Result<Vec<u8>, u32> {
    if controls.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for control in controls {
        if !valid_oid(&control.oid) || control.oid.len() > MAX_BER_LEN {
            return Err(LDAP_ENCODING_ERROR);
        }
        let mut body = ber_octet_string(control.oid.as_bytes());
        if control.critical {
            body.extend_from_slice(&ber_boolean(true));
        }
        if let Some(bytes) = &control.value {
            if bytes.len() > MAX_BER_LEN {
                return Err(LDAP_ENCODING_ERROR);
            }
            body.extend_from_slice(&ber_octet_string(bytes));
        }
        if out.len() + body.len() > MAX_BER_LEN {
            return Err(LDAP_ENCODING_ERROR);
        }
        out.extend_from_slice(&ber_tlv(TAG_SEQUENCE, &body));
    }
    Ok(ber_tlv(0xa0, &out))
}

pub(super) fn decode_controls(src: &[u8]) -> Result<Vec<Control>, u32> {
    if src.is_empty() {
        return Ok(Vec::new());
    }
    let (list, rest) = ber_decode_one(src)?;
    if list.tag != 0xa0 || list.val.is_empty() || !rest.is_empty() {
        return Err(LDAP_DECODING_ERROR);
    }
    let mut cur = list.val;
    let mut out = Vec::new();
    let mut budget = MAX_BER_LEN;
    while !cur.is_empty() {
        let (item, next) = ber_decode_one(cur)?;
        if item.tag != TAG_SEQUENCE {
            return Err(LDAP_DECODING_ERROR);
        }
        budget = budget
            .checked_sub(std::mem::size_of::<Control>() + item.val.len())
            .ok_or(LDAP_DECODING_ERROR)?;
        let (name, mut tail) = ber_decode_one(item.val)?;
        let oid = std::str::from_utf8(name.val).map_err(|_| LDAP_DECODING_ERROR)?;
        if name.tag != TAG_OCTET_STRING || !valid_oid(oid) {
            return Err(LDAP_DECODING_ERROR);
        }
        let mut critical = false;
        if tail.first() == Some(&TAG_BOOLEAN) {
            let (b, rest) = ber_decode_one(tail)?;
            if b.val.len() != 1 {
                return Err(LDAP_DECODING_ERROR);
            }
            critical = b.val[0] != 0;
            tail = rest;
        }
        let value = if tail.is_empty() {
            None
        } else {
            let (data, rest) = ber_decode_one(tail)?;
            if data.tag != TAG_OCTET_STRING || !rest.is_empty() {
                return Err(LDAP_DECODING_ERROR);
            }
            Some(data.val.to_vec())
        };
        out.push(Control {
            oid: oid.to_owned(),
            critical,
            value,
        });
        cur = next;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_empty_and_omitted_controls_remain_distinct() {
        let values = vec![
            Control {
                oid: "1.2".to_owned(),
                critical: false,
                value: None,
            },
            Control {
                oid: "1.3".to_owned(),
                critical: false,
                value: Some(Vec::new()),
            },
            Control {
                oid: "2.5.1".to_owned(),
                critical: true,
                value: Some(vec![0, 0xff, 1]),
            },
        ];
        let wire = encode_controls(&values).unwrap();
        assert_eq!(&wire[2..9], b"\x30\x05\x04\x031.2");
        assert_eq!(decode_controls(&wire).unwrap(), values);
        unsafe {
            let a = alloc_controls::<u8>(&values);
            let w = alloc_controls::<u16>(&values);
            assert_eq!(read_controls(a).unwrap(), values);
            assert_eq!(read_controls(w).unwrap(), values);
            ldap_controls_freeA(a);
            ldap_controls_freeW(w);
        }
    }

    #[test]
    fn control_envelope_is_exact() {
        for invalid in [
            b"\xa0\x00".as_slice(),
            b"\xa0\x07\x30\x05\x04\x031..",
            b"\xa0\x07\x30\x05\x04\x031.2\x00",
            b"\xa0\x09\x30\x07\x04\x031.2\x01\x00",
            b"\xa0\x0c\x30\x0a\x04\x031.2\x04\x00\x01\x01\xff",
        ] {
            assert_eq!(decode_controls(invalid), Err(LDAP_DECODING_ERROR));
        }
    }

    #[test]
    fn timeval_uses_two_signed_win32_longs_even_when_unaligned() {
        let mut buf = [0x5au8; 10];
        let tv = unsafe { buf.as_mut_ptr().add(1).cast::<LdapTimeval>() };
        unsafe {
            tv.write_unaligned(LdapTimeval {
                tv_sec: 3,
                tv_usec: 999_999,
            });
            assert_eq!(
                read_timeout(tv).unwrap(),
                Some(Duration::from_micros(3_999_999))
            );
            for (tv_sec, tv_usec) in [(-1, 0), (0, -1), (1, 1_000_000)] {
                tv.write_unaligned(LdapTimeval { tv_sec, tv_usec });
                assert_eq!(read_timeout(tv), Err(LDAP_PARAM_ERROR));
            }
        }
        assert_eq!(buf[0], 0x5a);
        assert_eq!(buf[9], 0x5a);
    }
}
