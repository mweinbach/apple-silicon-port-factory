//! CRL_DIST_POINT, CRL_ISSUING_DIST_POINT and their GeneralNames fields.
//! Wine 12.0-rc2 dlls/crypt32/{encode.c,tests/encode.c}, Copyright
//! 2005-2008 Juan Lang, LGPL-2.1-or-later. Layouts from include/wincrypt.h.

use super::super::asn1::{encode_der_tlv, CertAltNameEntry, CertAltNameInfo};
use super::super::{decode, guest_writable};
use super::*;
use crate::misc::wintrust::{self, CryptBitBlob};
use crate::types::E_INVALIDARG;
use std::mem::offset_of;

const INVALID_IA5: u32 = 0x8009_2022;
const INVALID_ARG: u32 = E_INVALIDARG as u32;
const ACCESS_VIOLATION: u32 = 0xc000_0005;

#[repr(C)]
struct Name {
    choice: u32,
    full: CertAltNameInfo,
}

#[repr(C)]
struct Point {
    name: Name,
    reasons: CryptBitBlob,
    issuer: CertAltNameInfo,
}

#[repr(C)]
struct Points {
    count: u32,
    items: *const Point,
}

#[repr(C)]
struct Issuer {
    name: Name,
    users: i32,
    authorities: i32,
    reasons: CryptBitBlob,
    indirect: i32,
}

const _: () = {
    assert!(size_of::<CertAltNameEntry>() == 24);
    assert!(offset_of!(CertAltNameEntry, payload) == 8);
    assert!(size_of::<Name>() == 24);
    assert!(size_of::<Issuer>() == 64);
    assert!(offset_of!(Issuer, users) == 24);
    assert!(offset_of!(Issuer, reasons) == 32);
    assert!(offset_of!(Issuer, indirect) == 56);
    assert!(size_of::<Point>() == 64);
    assert!(offset_of!(Point, reasons) == 24);
    assert!(offset_of!(Point, issuer) == 48);
    assert!(size_of::<Points>() == 16);
};

fn append(out: &mut Vec<u8>, tag: u8, data: &[u8]) -> Result<(), u32> {
    if data.len() > MAX_EXTENSION || out.len() + data.len() > MAX_EXTENSION {
        return Err(LARGE);
    }
    let item = encode_der_tlv(tag, data);
    if out.len() + item.len() > MAX_EXTENSION {
        return Err(LARGE);
    }
    out.extend_from_slice(&item);
    Ok(())
}

unsafe fn ia5(ptr: *const u16, base: u32, out_size: *mut u32) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Err(ACCESS_VIOLATION);
    }
    let mut value = Vec::new();
    let mut end = 0;
    for i in 0..=u16::MAX as usize {
        let at = ptr.wrapping_add(i);
        let addr = at as usize;
        if addr.saturating_add(2) > end {
            let available = (4096 - addr % 4096).max(2);
            if !guest_readable(at.cast::<u8>(), available) {
                return Err(ACCESS_VIOLATION);
            }
            end = addr.checked_add(available).ok_or(ACCESS_VIOLATION)?;
        }
        let unit = at.read_unaligned();
        match unit {
            0 => return Ok(value),
            1..=127 => value.push(unit as u8),
            _ => {
                // GET_CERT_ALT_NAME_VALUE_ERR_INDEX occupies bits 0..15.
                if guest_writable(out_size, 1) {
                    out_size.write_unaligned(base | i as u32);
                }
                return Err(INVALID_IA5);
            }
        }
    }
    Err(LARGE)
}

unsafe fn general_names(
    info: *const CertAltNameInfo,
    prefix: u32,
    out_size: *mut u32,
) -> Result<Vec<u8>, u32> {
    if !guest_readable(info, 1) {
        return Err(ACCESS_VIOLATION);
    }
    let count = addr_of!((*info).c_alt_entry).read_unaligned() as usize;
    if count > MAX_NAMES {
        return Err(LARGE);
    }
    let mut inner = Vec::new();
    if count == 0 {
        return Ok(inner);
    }
    let entries = addr_of!((*info).rg_alt_entry).read_unaligned();
    if !guest_readable(entries, count) {
        return Err(ACCESS_VIOLATION);
    }
    for i in 0..count {
        let item = entries.add(i);
        let choice = addr_of!((*item).dw_alt_name_choice).read_unaligned();
        // Read only the selected union member. A pointer uses the first
        // eight bytes and leaves the other half uninitialized.
        let payload = addr_of!((*item).payload);
        match choice {
            2 | 3 | 7 => {
                let ptr = payload.cast::<*const u16>().read_unaligned();
                let data = ia5(ptr, prefix | ((i as u32) << 16), out_size)?;
                append(&mut inner, 0x80 | (choice - 1) as u8, &data)?;
            }
            5 | 8 => {
                if payload.cast::<u32>().read_unaligned() as usize > MAX_EXTENSION {
                    return Err(LARGE);
                }
                let data = asn1::read_blob_slice(payload.cast()).ok_or(ACCESS_VIOLATION)?;
                if data.is_empty() {
                    return Err(err::ERROR_INVALID_DATA);
                }
                append(&mut inner, if choice == 5 { 0xa4 } else { 0x87 }, data)?;
            }
            9 => {
                let ptr = payload.cast::<*const u8>().read_unaligned();
                let name = oid::text_bounded(ptr, 1024)?;
                let oid = std::str::from_utf8(&name).map_err(|_| err::ERROR_INVALID_DATA)?;
                let value = wintrust::encode_oid_str(oid).ok_or(err::ERROR_INVALID_DATA)?;
                append(&mut inner, 0x88, &value)?;
            }
            _ => return Err(err::ERROR_INVALID_DATA),
        }
    }
    Ok(inner)
}

unsafe fn name(field: *const Name, prefix: u32, out_size: *mut u32) -> Result<Vec<u8>, u32> {
    match addr_of!((*field).choice).read_unaligned() {
        0 => Ok(Vec::new()),
        1 => {
            let full = general_names(addr_of!((*field).full), prefix, out_size)?;
            Ok(encode_der_tlv(0xa0, &encode_der_tlv(0xa0, &full)))
        }
        _ => Err(INVALID_ARG),
    }
}

unsafe fn encode_reasons(out: &mut Vec<u8>, tag: u8, mask: *const CryptBitBlob) -> Result<(), u32> {
    let count = addr_of!((*mask).cb_data).read_unaligned() as usize;
    if count == 0 {
        return Ok(());
    }
    if count > MAX_EXTENSION {
        return Err(LARGE);
    }
    let unused = addr_of!((*mask).c_unused_bits).read_unaligned();
    if unused > 7 {
        return Err(INVALID_ARG);
    }
    let bytes = addr_of!((*mask).pb_data).read_unaligned();
    if !guest_readable(bytes, count) {
        return Err(ACCESS_VIOLATION);
    }
    let mut data = vec![unused as u8];
    data.extend_from_slice(std::slice::from_raw_parts(bytes, count));
    data[count] &= 0xff << unused;
    append(out, tag, &data)
}

unsafe fn issuer(point: *const Issuer, out_size: *mut u32) -> Result<Vec<u8>, u32> {
    if !guest_readable(point, 1) {
        return Err(ACCESS_VIOLATION);
    }
    let mut body = name(addr_of!((*point).name), 0, out_size)?;
    if addr_of!((*point).users).read_unaligned() != 0 {
        append(&mut body, 0x81, &[0xff])?;
    }
    if addr_of!((*point).authorities).read_unaligned() != 0 {
        append(&mut body, 0x82, &[0xff])?;
    }
    encode_reasons(&mut body, 0x83, addr_of!((*point).reasons))?;
    if addr_of!((*point).indirect).read_unaligned() != 0 {
        append(&mut body, 0x84, &[0xff])?;
    }
    Ok(body)
}

unsafe fn points(list: *const Points, out_size: *mut u32) -> Result<Vec<u8>, u32> {
    if !guest_readable(list, 1) {
        return Err(ACCESS_VIOLATION);
    }
    let count = addr_of!((*list).count).read_unaligned() as usize;
    if count == 0 {
        return Err(INVALID_ARG);
    }
    if count > MAX_ITEMS {
        return Err(LARGE);
    }
    let array = addr_of!((*list).items).read_unaligned();
    if !guest_readable(array, count) {
        return Err(ACCESS_VIOLATION);
    }
    let mut result = vec![];
    for i in 0..count {
        let point = array.add(i);
        let prefix = (i as u32 & 0x7f) << 24;
        let mut body = name(addr_of!((*point).name), prefix, out_size)?;
        encode_reasons(&mut body, 0x81, addr_of!((*point).reasons))?;
        let issuer = addr_of!((*point).issuer);
        if addr_of!((*issuer).c_alt_entry).read_unaligned() != 0 {
            let names = general_names(issuer, prefix | 0x8000_0000, out_size)?;
            append(&mut body, 0xa2, &names)?;
        }
        append(&mut result, 0x30, &body)?;
    }
    Ok(result)
}

pub(in crate::misc::crypt32) unsafe fn encode(
    kind: usize,
    info: *const c_void,
    out_size: *mut u32,
) -> Result<Vec<u8>, u32> {
    let body = match kind {
        decode::X509_ISSUING_DIST_POINT => issuer(info.cast(), out_size)?,
        decode::X509_CRL_DIST_POINTS => points(info.cast(), out_size)?,
        asn1::X509_ALTERNATE_NAME => general_names(info.cast(), 0, out_size)?,
        _ => return Err(INVALID_ARG),
    };
    let mut result = Vec::new();
    append(&mut result, 0x30, &body)?;
    Ok(result)
}
