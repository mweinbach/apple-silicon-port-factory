//! Offline LDAP control construction and parsing. WinLDAP contracts adapted
//! from Wine 12.0-rc2 dlls/wldap32/{control,page,parse}.c and include/winldap.h.
//! Copyright 2005 Hans Leidekker. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//! The wire values use the parent BER codec and the ASN.1 layouts in RFC 2696,
//! RFC 2891 and draft-ietf-ldapext-ldapv3-vlv.

use super::results::{check_slots, slot};
use super::*;

pub(super) const PAGE_OID: &str = "1.2.840.113556.1.4.319";
pub(super) const SORT_OID: &str = "1.2.840.113556.1.4.473";
const SORT_RESPONSE: &str = "1.2.840.113556.1.4.474";
const VLV_REQUEST: &str = "2.16.840.1.113730.3.4.9";
const VLV_RESPONSE: &str = "2.16.840.1.113730.3.4.10";

#[repr(C)]
pub struct LdapSortKey<T> {
    pub attr: *mut T,
    pub rule: *mut T,
    pub reverse: u8,
}

#[repr(C)]
pub struct LdapVlvInfo {
    pub version: i32,
    pub before_count: u32,
    pub after_count: u32,
    pub offset: u32,
    pub count: u32,
    pub attr_value: *mut BerVal,
    pub context: *mut BerVal,
    pub extra_data: *mut c_void,
}

const _: () = assert!(std::mem::size_of::<LdapSortKey<u8>>() == 24);
const _: () = assert!(std::mem::offset_of!(LdapSortKey<u16>, reverse) == 16);
const _: () = assert!(std::mem::size_of::<LdapVlvInfo>() == 48);
const _: () = assert!(std::mem::offset_of!(LdapVlvInfo, attr_value) == 24);
const _: () = assert!(std::mem::offset_of!(LdapVlvInfo, context) == 32);

// All three control families are local operations on caller-supplied data.
// The result inside a response control is distinct from the parser's status.
fn local(ld: usize, invalid: u32, operation: impl FnOnce() -> Result<(), u32>) -> u32 {
    // Keep the handle's allocation alive if another thread unbinds while
    // we're copying controls. No session lock is needed for local BER work.
    let owner = session(ld);
    let status = if owner.is_some() {
        operation().err().unwrap_or(LDAP_SUCCESS)
    } else {
        invalid
    };
    // Map VLV's -1 return for null arguments to the LDAP parameter error.
    let error = if status == u32::MAX {
        LDAP_PARAM_ERROR
    } else {
        status
    };
    set_ldap_error(ld, error);
    status
}

// Bound the aggregate, including repeated references to the same guest input.
fn append(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) -> Result<(), u32> {
    if bytes.len() > MAX_BER_LEN || out.len() > MAX_BER_LEN - bytes.len() {
        return Err(LDAP_ENCODING_ERROR);
    }
    // One tag and at most five definite-length octets at MAX_BER_LEN.
    out.try_reserve(bytes.len() + 6)
        .map_err(|_| LDAP_NO_MEMORY)?;
    out.push(tag);
    ber_push_len(out, bytes.len());
    if out.len() + bytes.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    out.extend_from_slice(bytes);
    Ok(())
}

fn number(out: &mut Vec<u8>, n: u32) -> Result<(), u32> {
    if n > i32::MAX as u32 {
        return Err(LDAP_PARAM_ERROR);
    }
    append(out, TAG_INTEGER, &ber_int_bytes(i64::from(n)))
}

fn request(oid: &str, critical: u8, body: &[u8]) -> Result<Control, u32> {
    let mut bytes = Vec::new();
    append(&mut bytes, TAG_SEQUENCE, body)?;
    // Keep created controls within the aggregate budget of read_controls.
    if std::mem::size_of::<Control>() + oid.len() + bytes.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    Ok(Control {
        oid: oid.to_owned(),
        critical: critical != 0,
        value: Some(bytes),
    })
}

// ldap_encode_sort_control fills a caller-owned header. ldap_create_* returns
// an additional heap allocation for that header. Both transfer the two fields.
enum Output<T> {
    Create(*mut *mut LdapControl<T>),
    Encode(*mut LdapControl<T>),
}

impl<T> Output<T> {
    unsafe fn store(
        self,
        critical: u8,
        make: impl FnOnce() -> Result<Control, u32>,
    ) -> Result<(), u32> {
        let writable = match self {
            Self::Create(out) => guest_span(out, 1, true),
            Self::Encode(out) => guest_span(out, 1, true),
        };
        if !writable {
            return Err(LDAP_PARAM_ERROR);
        }
        let control = alloc_control::<T>(&make()?);
        if control.is_null() {
            return Err(LDAP_NO_MEMORY);
        }
        // Preserve the caller's one-byte BOOLEAN in the Windows structure.
        ptr::addr_of_mut!((*control).critical).write_unaligned(critical);
        match self {
            Self::Create(out) => out.write_unaligned(control),
            Self::Encode(out) => {
                ptr::copy_nonoverlapping(
                    control.cast::<u8>(),
                    out.cast::<u8>(),
                    std::mem::size_of::<LdapControl<T>>(),
                );
                crate::heap::free(control.cast());
            }
        }
        Ok(())
    }
}

fn take<'a>(input: &mut &'a [u8], tag: u8) -> Result<&'a [u8], u32> {
    let (field, rest) = ber_decode_one(input)?;
    if field.tag != tag {
        return Err(LDAP_DECODING_ERROR);
    }
    *input = rest;
    Ok(field.val)
}

fn last_field(mut input: &[u8], tag: u8) -> Result<&[u8], u32> {
    let value = take(&mut input, tag)?;
    if !input.is_empty() {
        return Err(LDAP_DECODING_ERROR);
    }
    Ok(value)
}

fn take_number(input: &mut &[u8], tag: u8) -> Result<u32, u32> {
    let value = take(input, tag)?;
    // LDAP maxInt is 2^31 - 1. Do not wrap a negative BER integer to ULONG.
    if value.len() > 4 {
        return Err(LDAP_DECODING_ERROR);
    }
    u32::try_from(ber_decode_int(value)?).map_err(|_| LDAP_DECODING_ERROR)
}

fn response<'a>(controls: &'a [Control], oid: &str) -> Result<&'a [u8], u32> {
    // Wine selects the last matching OID. An empty value is a decoding
    // failure, distinct from a response lacking the requested control.
    let control = controls
        .iter()
        .rev()
        .find(|c| c.oid == oid)
        .ok_or(LDAP_CONTROL_NOT_FOUND)?;
    let value = control.value.as_deref().ok_or(LDAP_DECODING_ERROR)?;
    last_field(value, TAG_SEQUENCE)
}

fn owned_berval(bytes: &[u8]) -> Result<*mut BerVal, u32> {
    let value = unsafe { alloc_berval(bytes) };
    if value.is_null() {
        return Err(LDAP_NO_MEMORY);
    }
    Ok(value)
}

// ldap_get_next_page uses a critical page request. Public constructors
// preserve the supplied critical flag on the returned control.
pub(super) fn page_control(size: u32, cookie: &[u8]) -> Result<Control, u32> {
    let mut body = Vec::new();
    number(&mut body, size)?;
    append(&mut body, TAG_OCTET_STRING, cookie)?;
    request(PAGE_OID, 1, &body)
}

fn page_fields(controls: &[Control]) -> Result<(u32, &[u8]), u32> {
    let mut body = response(controls, PAGE_OID)?;
    let size = take_number(&mut body, TAG_INTEGER)?;
    Ok((size, last_field(body, TAG_OCTET_STRING)?))
}

pub(super) fn parse_page(controls: &[Control]) -> Result<(u32, Vec<u8>), u32> {
    let (size, bytes) = page_fields(controls)?;
    let mut cookie = Vec::new();
    cookie
        .try_reserve_exact(bytes.len())
        .map_err(|_| LDAP_NO_MEMORY)?;
    cookie.extend_from_slice(bytes);
    Ok((size, cookie))
}

unsafe fn create_page<T>(
    ld: usize,
    size: u32,
    cookie: *const BerVal,
    critical: u8,
    out: *mut *mut LdapControl<T>,
) -> u32 {
    local(ld, LDAP_PARAM_ERROR, || {
        Output::Create(out).store(critical, || {
            let bytes = if cookie.is_null() {
                &[][..]
            } else {
                berval_bytes(cookie).ok_or(LDAP_PARAM_ERROR)?
            };
            page_control(size, bytes)
        })
    })
}

pub unsafe extern "win64" fn ldap_create_page_controlA(
    ld: usize,
    size: u32,
    cookie: *const BerVal,
    critical: u8,
    out: *mut *mut LdapControl<u8>,
) -> u32 {
    create_page(ld, size, cookie, critical, out)
}

pub unsafe extern "win64" fn ldap_create_page_controlW(
    ld: usize,
    size: u32,
    cookie: *const BerVal,
    critical: u8,
    out: *mut *mut LdapControl<u16>,
) -> u32 {
    create_page(ld, size, cookie, critical, out)
}

unsafe fn parse_page_control<T: Copy>(
    ld: usize,
    controls: *const *mut LdapControl<T>,
    count: *mut u32,
    cookie: *mut *mut BerVal,
) -> u32 {
    local(ld, LDAP_PARAM_ERROR, || {
        if controls.is_null() || count.is_null() || cookie.is_null() {
            return Err(LDAP_PARAM_ERROR);
        }
        check_slots(&[slot(count), slot(cookie)])?;
        let controls = read_controls(controls)?;
        let (size, bytes) = page_fields(&controls)?;
        let bv = owned_berval(bytes)?;
        count.write_unaligned(size);
        cookie.write_unaligned(bv);
        Ok(())
    })
}

pub unsafe extern "win64" fn ldap_parse_page_controlA(
    ld: usize,
    controls: *const *mut LdapControl<u8>,
    count: *mut u32,
    cookie: *mut *mut BerVal,
) -> u32 {
    parse_page_control(ld, controls, count, cookie)
}

pub unsafe extern "win64" fn ldap_parse_page_controlW(
    ld: usize,
    controls: *const *mut LdapControl<u16>,
    count: *mut u32,
    cookie: *mut *mut BerVal,
) -> u32 {
    parse_page_control(ld, controls, count, cookie)
}

pub(super) unsafe fn sort_control<T: Copy>(
    keys: *const *mut LdapSortKey<T>,
    critical: u8,
) -> Result<Control, u32> {
    let count = terminated_len(keys, MAX_BER_LEN, |key| key.is_null()).ok_or(LDAP_PARAM_ERROR)?;
    let mut body = Vec::new();
    for index in 0..count {
        let key = keys.wrapping_add(index).read_unaligned();
        if !guest_span(key, 1, false) {
            return Err(LDAP_PARAM_ERROR);
        }
        let key = key.read_unaligned();
        let mut fields = Vec::new();
        append(
            &mut fields,
            TAG_OCTET_STRING,
            read_text(key.attr)?.as_bytes(),
        )?;
        if !key.rule.is_null() {
            append(&mut fields, 0x80, read_text(key.rule)?.as_bytes())?;
        }
        if key.reverse != 0 {
            append(&mut fields, 0x81, &[0xff])?;
        }
        append(&mut body, TAG_SEQUENCE, &fields)?;
    }
    request(SORT_OID, critical, &body)
}

unsafe fn write_sort<T: Copy>(
    ld: usize,
    keys: *const *mut LdapSortKey<T>,
    critical: u8,
    out: Output<T>,
) -> u32 {
    local(ld, LDAP_PARAM_ERROR, || {
        out.store(critical, || sort_control(keys, critical))
    })
}

pub unsafe extern "win64" fn ldap_create_sort_controlA(
    ld: usize,
    keys: *const *mut LdapSortKey<u8>,
    critical: u8,
    out: *mut *mut LdapControl<u8>,
) -> u32 {
    write_sort(ld, keys, critical, Output::Create(out))
}

pub unsafe extern "win64" fn ldap_create_sort_controlW(
    ld: usize,
    keys: *const *mut LdapSortKey<u16>,
    critical: u8,
    out: *mut *mut LdapControl<u16>,
) -> u32 {
    write_sort(ld, keys, critical, Output::Create(out))
}

pub unsafe extern "win64" fn ldap_encode_sort_controlA(
    ld: usize,
    keys: *const *mut LdapSortKey<u8>,
    out: *mut LdapControl<u8>,
    critical: u8,
) -> u32 {
    write_sort(ld, keys, critical, Output::Encode(out))
}

pub unsafe extern "win64" fn ldap_encode_sort_controlW(
    ld: usize,
    keys: *const *mut LdapSortKey<u16>,
    out: *mut LdapControl<u16>,
    critical: u8,
) -> u32 {
    write_sort(ld, keys, critical, Output::Encode(out))
}

unsafe fn parse_sort<T: Copy>(
    ld: usize,
    controls: *const *mut LdapControl<T>,
    result: *mut u32,
    attr: *mut *mut T,
) -> u32 {
    local(ld, LDAP_PARAM_ERROR, || {
        let controls = read_controls(controls)?;
        let mut body = response(&controls, SORT_RESPONSE)?;
        if result.is_null() {
            return Err(LDAP_PARAM_ERROR);
        }
        check_slots(&[slot(result), slot(attr)])?;
        let code = take_number(&mut body, TAG_ENUMERATED)?;
        let mut name = ptr::null_mut();
        if !body.is_empty() {
            let text =
                std::str::from_utf8(last_field(body, 0x80)?).map_err(|_| LDAP_DECODING_ERROR)?;
            if text.contains('\0') {
                return Err(LDAP_DECODING_ERROR);
            }
            if !attr.is_null() {
                name = alloc_text::<T>(text);
                if name.is_null() {
                    return Err(LDAP_NO_MEMORY);
                }
            }
        }
        result.write_unaligned(code);
        if !attr.is_null() {
            attr.write_unaligned(name);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ldap_parse_sort_controlA(
    ld: usize,
    controls: *const *mut LdapControl<u8>,
    result: *mut u32,
    attr: *mut *mut u8,
) -> u32 {
    parse_sort(ld, controls, result, attr)
}

pub unsafe extern "win64" fn ldap_parse_sort_controlW(
    ld: usize,
    controls: *const *mut LdapControl<u16>,
    result: *mut u32,
    attr: *mut *mut u16,
) -> u32 {
    parse_sort(ld, controls, result, attr)
}

unsafe fn vlv_control(info: *const LdapVlvInfo, critical: u8) -> Result<Control, u32> {
    if !guest_span(info, 1, false) {
        return Err(LDAP_PARAM_ERROR);
    }
    // Version and extra_data are local metadata. Read only the fields in
    // the selected CHOICE, since an assertion replaces the offset and count.
    let mut body = Vec::new();
    number(
        &mut body,
        ptr::addr_of!((*info).before_count).read_unaligned(),
    )?;
    number(
        &mut body,
        ptr::addr_of!((*info).after_count).read_unaligned(),
    )?;
    let attr = ptr::addr_of!((*info).attr_value).read_unaligned();
    if attr.is_null() {
        let mut index = Vec::new();
        number(&mut index, ptr::addr_of!((*info).offset).read_unaligned())?;
        number(&mut index, ptr::addr_of!((*info).count).read_unaligned())?;
        append(&mut body, 0xa0, &index)?;
    } else {
        let assertion = berval_bytes(attr).ok_or(LDAP_PARAM_ERROR)?;
        append(&mut body, 0x81, assertion)?;
    }
    let context = ptr::addr_of!((*info).context).read_unaligned();
    if !context.is_null() {
        let bytes = berval_bytes(context).ok_or(LDAP_PARAM_ERROR)?;
        append(&mut body, TAG_OCTET_STRING, bytes)?;
    }
    request(VLV_REQUEST, critical, &body)
}

unsafe fn create_vlv<T>(
    ld: usize,
    info: *const LdapVlvInfo,
    critical: u8,
    out: *mut *mut LdapControl<T>,
) -> i32 {
    local(ld, u32::MAX, || {
        if out.is_null() {
            return Err(u32::MAX);
        }
        Output::Create(out).store(critical, || vlv_control(info, critical))
    }) as i32
}

pub unsafe extern "win64" fn ldap_create_vlv_controlA(
    ld: usize,
    info: *const LdapVlvInfo,
    critical: u8,
    out: *mut *mut LdapControl<u8>,
) -> i32 {
    create_vlv(ld, info, critical, out)
}

pub unsafe extern "win64" fn ldap_create_vlv_controlW(
    ld: usize,
    info: *const LdapVlvInfo,
    critical: u8,
    out: *mut *mut LdapControl<u16>,
) -> i32 {
    create_vlv(ld, info, critical, out)
}

unsafe fn parse_vlv<T: Copy>(
    ld: usize,
    controls: *const *mut LdapControl<T>,
    target: *mut u32,
    count: *mut u32,
    context: *mut *mut BerVal,
    result: *mut i32,
) -> i32 {
    local(ld, u32::MAX, || {
        if controls.is_null() {
            return Err(u32::MAX);
        }
        check_slots(&[slot(target), slot(count), slot(context), slot(result)])?;
        let controls = read_controls(controls)?;
        let mut body = response(&controls, VLV_RESPONSE)?;
        let position = take_number(&mut body, TAG_INTEGER)?;
        let estimate = take_number(&mut body, TAG_INTEGER)?;
        let code = take_number(&mut body, TAG_ENUMERATED)?;
        let mut bv = ptr::null_mut();
        if !body.is_empty() {
            let bytes = last_field(body, TAG_OCTET_STRING)?;
            if !context.is_null() {
                bv = owned_berval(bytes)?;
            }
        }
        if !target.is_null() {
            target.write_unaligned(position);
        }
        if !count.is_null() {
            count.write_unaligned(estimate);
        }
        if !context.is_null() {
            context.write_unaligned(bv);
        }
        if !result.is_null() {
            result.write_unaligned(code as i32);
        }
        Ok(())
    }) as i32
}

pub unsafe extern "win64" fn ldap_parse_vlv_controlA(
    ld: usize,
    controls: *const *mut LdapControl<u8>,
    target: *mut u32,
    count: *mut u32,
    context: *mut *mut BerVal,
    result: *mut i32,
) -> i32 {
    parse_vlv(ld, controls, target, count, context, result)
}

pub unsafe extern "win64" fn ldap_parse_vlv_controlW(
    ld: usize,
    controls: *const *mut LdapControl<u16>,
    target: *mut u32,
    count: *mut u32,
    context: *mut *mut BerVal,
    result: *mut i32,
) -> i32 {
    parse_vlv(ld, controls, target, count, context, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn odd<T>(storage: &mut [u64; 8]) -> *mut T {
        assert!(std::mem::size_of::<T>() < std::mem::size_of_val(storage));
        storage.as_mut_ptr().cast::<u8>().wrapping_add(1).cast()
    }

    fn received(oid: &str, bytes: &[u8]) -> Control {
        Control {
            oid: oid.to_owned(),
            critical: false,
            value: Some(bytes.to_vec()),
        }
    }

    unsafe fn check_request<T: Copy>(
        p: *const LdapControl<T>,
        oid: &str,
        critical: u8,
        value: &[u8],
    ) {
        assert!(!p.is_null());
        let fields = p.read_unaligned();
        let bytes = p.cast::<u8>();
        assert_eq!(bytes.add(12).cast::<u32>().read_unaligned(), 0);
        assert_eq!(bytes.add(25).cast::<[u8; 7]>().read_unaligned(), [0; 7]);
        assert_eq!(read_text(fields.oid).unwrap(), oid);
        assert_eq!(fields.critical, critical);
        assert_eq!(berval_bytes(&fields.value), Some(value));
    }

    #[test]
    fn control_signatures_and_ordinals_match_winldap() {
        type Page<T> = unsafe extern "win64" fn(
            usize,
            u32,
            *const BerVal,
            u8,
            *mut *mut LdapControl<T>,
        ) -> u32;
        type ParsePage<T> = unsafe extern "win64" fn(
            usize,
            *const *mut LdapControl<T>,
            *mut u32,
            *mut *mut BerVal,
        ) -> u32;
        type Sort<T> = unsafe extern "win64" fn(
            usize,
            *const *mut LdapSortKey<T>,
            u8,
            *mut *mut LdapControl<T>,
        ) -> u32;
        type Encode<T> = unsafe extern "win64" fn(
            usize,
            *const *mut LdapSortKey<T>,
            *mut LdapControl<T>,
            u8,
        ) -> u32;
        type ParseSort<T> = unsafe extern "win64" fn(
            usize,
            *const *mut LdapControl<T>,
            *mut u32,
            *mut *mut T,
        ) -> u32;
        type Vlv<T> = unsafe extern "win64" fn(
            usize,
            *const LdapVlvInfo,
            u8,
            *mut *mut LdapControl<T>,
        ) -> i32;
        type ParseVlv<T> = unsafe extern "win64" fn(
            usize,
            *const *mut LdapControl<T>,
            *mut u32,
            *mut u32,
            *mut *mut BerVal,
            *mut i32,
        ) -> i32;
        macro_rules! verify {
            ($ordinal:literal, $function:ident, $ty:ty) => {{
                let function: $ty = $function;
                let expected = Some(function as *const ());
                assert_eq!(
                    crate::lookup("wldap32.dll", stringify!($function)),
                    expected
                );
                assert_eq!(crate::lookup_ordinal("wldap32.dll", $ordinal), expected);
            }};
        }
        verify!(99, ldap_create_page_controlA, Page<u8>);
        verify!(100, ldap_create_page_controlW, Page<u16>);
        verify!(102, ldap_create_sort_controlA, Sort<u8>);
        verify!(103, ldap_create_sort_controlW, Sort<u16>);
        verify!(115, ldap_encode_sort_controlA, Encode<u8>);
        verify!(116, ldap_encode_sort_controlW, Encode<u16>);
        verify!(172, ldap_parse_page_controlA, ParsePage<u8>);
        verify!(173, ldap_parse_page_controlW, ParsePage<u16>);
        verify!(181, ldap_parse_sort_controlA, ParseSort<u8>);
        verify!(182, ldap_parse_sort_controlW, ParseSort<u16>);
        verify!(319, ldap_create_vlv_controlW, Vlv<u16>);
        verify!(320, ldap_create_vlv_controlA, Vlv<u8>);
        verify!(321, ldap_parse_vlv_controlW, ParseVlv<u16>);
        verify!(322, ldap_parse_vlv_controlA, ParseVlv<u8>);
    }

    #[test]
    fn page_binary_cookie_and_odd_guest_slots() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut input = [0, 0xff, 0x42];
            let (mut a, mut b, mut c, mut d) = ([0; 8], [0; 8], [0; 8], [0; 8]);
            let cookie = odd::<BerVal>(&mut a);
            cookie.write_unaligned(BerVal {
                bv_len: 3,
                bv_val: input.as_mut_ptr(),
            });
            let list = odd::<*mut LdapControl<u16>>(&mut b);
            assert_eq!(ldap_create_page_controlW(ld, 128, cookie, 0x80, list), 0);
            let p = list.read_unaligned();
            list.add(1).write_unaligned(ptr::null_mut());
            input.fill(0);
            check_request(
                p,
                PAGE_OID,
                0x80,
                b"\x30\x09\x02\x02\x00\x80\x04\x03\x00\xffB",
            );

            let count = odd::<u32>(&mut c);
            let out = odd::<*mut BerVal>(&mut d);
            assert_eq!(ldap_parse_page_controlW(ld, list, count, out), 0);
            assert_eq!(ldap_control_freeW(p), 0);
            assert_eq!(count.read_unaligned(), 128);
            let copied = out.read_unaligned();
            assert_eq!(berval_bytes(copied), Some(&[0, 0xff, 0x42][..]));
            ber_bvfree(copied);

            let mut stop = ptr::null_mut();
            assert_eq!(
                ldap_create_page_controlA(ld, 0, ptr::null(), 0, &mut stop),
                0
            );
            check_request(stop, PAGE_OID, 0, b"\x30\x05\x02\x01\x00\x04\x00");
            let list = [stop, ptr::null_mut()];
            assert_eq!(ldap_parse_page_controlA(ld, list.as_ptr(), count, out), 0);
            assert_eq!(count.read_unaligned(), 0);
            let empty = out.read_unaligned();
            assert_eq!(berval_bytes(empty), Some(&[][..]));
            ber_bvfree(empty);
            ldap_control_freeA(stop);
            assert_eq!(ldap_unbind_s(ld), 0);
        }
    }

    #[test]
    fn page_accepts_winber_lengths_and_rejects_malformed_fields() {
        let first = page_control(1, b"first").unwrap();
        let last = received(PAGE_OID, b"\x30\x84\0\0\0\x06\x02\x01\x03\x04\x01z");
        assert_eq!(parse_page(&[first, last]), Ok((3, vec![b'z'])));
        let max = i32::MAX as u32;
        let bytes = vec![0xff; 256];
        assert_eq!(
            parse_page(&[page_control(max, &bytes).unwrap()]),
            Ok((max, bytes))
        );
        assert_eq!(page_control(max + 1, b"").unwrap_err(), LDAP_PARAM_ERROR);
        assert_eq!(parse_page(&[]), Err(LDAP_CONTROL_NOT_FOUND));
        for bytes in [
            &b""[..],
            b"\x30\x80\x00\x00",
            b"\x30\x05\x02\x01\xff\x04\x00",
            b"\x30\x09\x02\x05\x00\x80\x00\x00\x00\x04\x00",
            b"\x30\x05\x0a\x01\x02\x04\x00",
            b"\x30\x05\x02\x01\x02\x04\x01",
            b"\x30\x07\x02\x01\x02\x04\x00\x04\x00",
            b"\x30\x05\x02\x01\x02\x04\x00\x00",
        ] {
            assert_eq!(
                parse_page(&[received(PAGE_OID, bytes)]),
                Err(LDAP_DECODING_ERROR)
            );
        }
    }

    #[test]
    fn sort_key_order_and_caller_owned_control() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut first = LdapSortKey {
                attr: b"cn\0".as_ptr().cast_mut(),
                rule: b"2.5.13.3\0".as_ptr().cast_mut(),
                reverse: 1,
            };
            let mut second = LdapSortKey {
                attr: b"sn\0".as_ptr().cast_mut(),
                rule: ptr::null_mut(),
                reverse: 0,
            };
            let keys = [&mut first as *mut _, &mut second, ptr::null_mut()];
            let mut out = ptr::null_mut();
            assert_eq!(ldap_create_sort_controlA(ld, keys.as_ptr(), 1, &mut out), 0);
            check_request(
                out,
                SORT_OID,
                1,
                b"\x30\x19\x30\x11\x04\x02cn\x80\x082.5.13.3\x81\x01\xff\x30\x04\x04\x02sn",
            );
            ldap_control_freeA(out);

            let (mut a, mut b, mut c, mut d) = ([0; 8], [0; 8], [0; 8], [0; 8]);
            let name = odd::<u16>(&mut a);
            name.write_unaligned(b'o' as u16);
            name.add(1).write_unaligned(b'u' as u16);
            name.add(2).write_unaligned(0);
            let key = odd::<LdapSortKey<u16>>(&mut b);
            key.write_unaligned(LdapSortKey {
                attr: name,
                rule: ptr::null_mut(),
                reverse: 0,
            });
            let list = odd::<*mut LdapSortKey<u16>>(&mut c);
            list.write_unaligned(key);
            list.add(1).write_unaligned(ptr::null_mut());
            let inline = odd::<LdapControl<u16>>(&mut d);
            assert_eq!(ldap_encode_sort_controlW(ld, list, inline, 0), 0);
            check_request(inline, SORT_OID, 0, b"\x30\x06\x30\x04\x04\x02ou");
            let fields = inline.read_unaligned();
            ldap_memfreeW(fields.oid);
            ldap_memfreeA(fields.value.bv_val);
            assert_eq!(ldap_unbind_s(ld), 0);
        }
    }

    #[test]
    fn sort_response_result_is_independent_of_parser_status() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut code = 0xdeadbeef;
            assert_eq!(
                ldap_parse_sort_controlA(ld, ptr::null(), &mut code, ptr::null_mut()),
                LDAP_CONTROL_NOT_FOUND
            );
            assert_eq!(code, 0xdeadbeef);

            let err = received(SORT_RESPONSE, b"\x30\x07\x0a\x01\x10\x80\x02sn");
            let list = alloc_controls::<u16>(&[err]);
            let mut name = ptr::null_mut();
            assert_eq!(ldap_parse_sort_controlW(ld, list, &mut code, &mut name), 0);
            ldap_controls_freeW(list);
            assert_eq!(code, 16);
            assert_eq!(read_text(name).unwrap(), "sn");
            ldap_memfreeW(name);

            let success = received(SORT_RESPONSE, b"\x30\x03\x0a\x01\x00");
            let list = alloc_controls::<u8>(&[success]);
            let mut attr = ptr::dangling_mut::<u8>();
            assert_eq!(ldap_parse_sort_controlA(ld, list, &mut code, &mut attr), 0);
            assert_eq!(code, 0);
            assert!(attr.is_null());
            assert_eq!(
                ldap_parse_sort_controlA(ld, list, &mut code, ptr::null_mut()),
                0
            );
            ldap_controls_freeA(list);

            let bad = received(SORT_RESPONSE, b"\x30\x06\x0a\x01\x10\x80\x01\0");
            let list = alloc_controls::<u8>(&[bad]);
            assert_eq!(
                ldap_parse_sort_controlA(ld, list, &mut code, &mut attr),
                LDAP_DECODING_ERROR
            );
            assert_eq!(code, 0);
            assert!(attr.is_null());
            ldap_controls_freeA(list);
            assert_eq!(ldap_unbind_s(ld), 0);
        }
    }

    #[test]
    fn vlv_offset_or_binary_assertion_and_context() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut info = LdapVlvInfo {
                version: 1,
                before_count: 1,
                after_count: 2,
                offset: 128,
                count: 1000,
                attr_value: ptr::null_mut(),
                context: ptr::null_mut(),
                extra_data: ptr::null_mut(),
            };
            let mut out = ptr::null_mut();
            assert_eq!(ldap_create_vlv_controlA(ld, &info, 0, &mut out), 0);
            check_request(
                out,
                VLV_REQUEST,
                0,
                b"\x30\x10\x02\x01\x01\x02\x01\x02\xa0\x08\x02\x02\0\x80\x02\x02\x03\xe8",
            );
            ldap_control_freeA(out);

            let mut assertion = BerVal {
                bv_len: 3,
                bv_val: b"\0\xffa".as_ptr().cast_mut(),
            };
            let mut context = BerVal {
                bv_len: 2,
                bv_val: b"\xff\0".as_ptr().cast_mut(),
            };
            info.attr_value = &mut assertion;
            info.context = &mut context;
            let mut scratch = [0; 8];
            let unaligned = odd::<LdapVlvInfo>(&mut scratch);
            unaligned.write_unaligned(info);
            let mut wide = ptr::null_mut();
            assert_eq!(ldap_create_vlv_controlW(ld, unaligned, 1, &mut wide), 0);
            check_request(
                wide,
                VLV_REQUEST,
                1,
                b"\x30\x0f\x02\x01\x01\x02\x01\x02\x81\x03\0\xffa\x04\x02\xff\0",
            );
            ldap_control_freeW(wide);
            assert_eq!(ldap_unbind_s(ld), 0);
        }
    }

    #[test]
    fn vlv_response_context_lifetime_and_optional_outputs() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let body = received(
                VLV_RESPONSE,
                b"\x30\x0d\x02\x01\x02\x02\x01\x04\x0a\x01\x3d\x04\x02\x00\xff",
            );
            let list = alloc_controls::<u8>(&[body]);
            let (mut target, mut count, mut code, mut context) = (0, 0, 0, ptr::null_mut());
            assert_eq!(
                ldap_parse_vlv_controlA(ld, list, &mut target, &mut count, &mut context, &mut code),
                0
            );
            ldap_controls_freeA(list);
            assert_eq!((target, count, code), (2, 4, 61));
            assert_eq!(berval_bytes(context), Some(&[0, 0xff][..]));
            ber_bvfree(context);

            let body = received(VLV_RESPONSE, b"\x30\x09\x02\x01\x01\x02\x01\x01\x0a\x01\0");
            let list = alloc_controls::<u16>(&[body]);
            assert_eq!(
                ldap_parse_vlv_controlW(
                    ld,
                    list,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut context,
                    &mut code
                ),
                0
            );
            assert!(context.is_null());
            assert_eq!(code, 0);
            ldap_controls_freeW(list);
            assert_eq!(ldap_unbind_s(ld), 0);
        }
    }

    #[test]
    fn overlapping_outputs_cannot_hide_a_returned_allocation() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let list = alloc_controls::<u8>(&[page_control(5, b"cookie").unwrap()]);
            let mut slots = [0x55u8; 16];
            let count = slots.as_mut_ptr().add(3).cast();
            let cookie = slots.as_mut_ptr().add(5).cast();
            assert_eq!(
                ldap_parse_page_controlA(ld, list, count, cookie),
                LDAP_PARAM_ERROR
            );
            assert_eq!(slots, [0x55; 16]);
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            ldap_controls_freeA(list);
            assert_eq!(ldap_unbind_s(ld), 0);
        }
    }

    #[test]
    fn invalid_arguments_fail_without_publishing_outputs() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut out = ptr::null_mut();
            let bad = BerVal {
                bv_len: 1,
                bv_val: ptr::null_mut(),
            };
            assert_eq!(
                ldap_create_page_controlA(ld, 1, &bad, 0, &mut out),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_create_page_controlA(ld, u32::MAX, ptr::null(), 0, &mut out),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_create_sort_controlA(ld, ptr::null(), 0, &mut out),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_create_vlv_controlA(ld, ptr::null(), 0, &mut out),
                LDAP_PARAM_ERROR as i32
            );
            assert_eq!(
                ldap_create_vlv_controlW(0, ptr::null(), 0, ptr::null_mut()),
                -1
            );
            assert!(out.is_null());

            let list = alloc_controls::<u8>(&[received(PAGE_OID, b"\x30\x03\x02\x01\x01")]);
            let mut count = 42;
            let mut cookie = ptr::null_mut();
            assert_eq!(
                ldap_parse_page_controlA(ld, list, &mut count, &mut cookie),
                LDAP_DECODING_ERROR
            );
            assert_eq!(count, 42);
            assert!(cookie.is_null());
            assert_eq!(LdapGetLastError(), LDAP_DECODING_ERROR);
            ldap_controls_freeA(list);
            assert_eq!(ldap_unbind_s(ld), 0);
            assert_eq!(
                ldap_create_page_controlA(ld, 1, ptr::null(), 0, &mut out),
                LDAP_PARAM_ERROR
            );
            assert!(out.is_null());
        }
    }
}
