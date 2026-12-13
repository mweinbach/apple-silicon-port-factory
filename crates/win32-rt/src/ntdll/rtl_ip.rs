//! Text and binary IP address conversions (no socket or network access).
//! Adapted from Wine 12.0-rc2 dlls/ntdll/rtlstr.c and dlls/ntdll/tests/rtl.c.
//! Copyright 1996-1998 Marcus Meissner, 2000 Alexandre Julliard,
//! 2003 Thomas Mertes. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::NTSTATUS;
use std::fmt::Write;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;

struct Cursor {
    data: Vec<u8>,
    pos: usize,
}

impl Cursor {
    unsafe fn new<C: Copy + Into<u32>>(src: *const C, ansi_limit: usize) -> Self {
        let mut data = Vec::new();
        while std::mem::size_of::<C>() > 1 || data.len() + 1 < ansi_limit {
            let c = src.add(data.len()).read_unaligned().into();
            if c == 0 {
                break;
            }
            data.push(u8::try_from(c).unwrap_or(0xff));
        }
        Self { data, pos: 0 }
    }
    fn at(&self, offset: usize) -> u8 {
        self.data.get(self.pos + offset).copied().unwrap_or(0)
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.at(0) != c {
            return false;
        }
        self.pos += 1;
        true
    }
    fn hex_prefix(&self) -> bool {
        self.at(0) == b'0' && self.at(1).eq_ignore_ascii_case(&b'x')
    }
    // IPv4's historical decimal, octal and hexadecimal grammar also
    // applies to explicit port numbers. A strict scope is always decimal.
    fn component(&mut self, strict: bool) -> Option<u32> {
        if self.eat(b'.') {
            return None;
        }
        let base = if self.hex_prefix() {
            self.pos += 2;
            if strict {
                return None;
            }
            16
        } else if self.at(0) == b'0' && self.at(1).is_ascii_digit() {
            self.pos += 1;
            if strict {
                return None;
            }
            8
        } else {
            10
        };
        let mut value = 0u32;
        let start = self.pos;
        while let Some(d) = (self.at(0) as char).to_digit(base) {
            let next = value.wrapping_mul(base).wrapping_add(d);
            if next < value {
                return None;
            }
            value = next;
            self.pos += 1;
        }
        (self.pos != start).then_some(value)
    }
    fn port(&mut self) -> Option<u16> {
        let value = self.component(false)?;
        (value != 0 && value <= u16::MAX as u32 && self.at(0) == 0)
            .then_some((value as u16).to_be())
    }
    fn ipv4(&mut self, strict: bool) -> Option<[u8; 4]> {
        let mut octets = [0u8; 4];
        let mut field = 0;
        let mut invalid_octet = false;
        let value = loop {
            let value = self.component(strict)?;
            if self.at(0) != b'.' {
                break value;
            }
            if field == 3 {
                return None;
            }
            // Check component ranges only after consuming the entire address.
            octets[field] = value as u8;
            if value > 255 {
                invalid_octet = true;
            }
            self.pos += 1;
            field += 1;
        };
        if (strict && field != 3)
            || invalid_octet
            || (field != 0 && value >> ((4 - field) * 8) != 0)
        {
            return None;
        }
        octets[field..].copy_from_slice(&value.to_be_bytes()[field..]);
        Some(octets)
    }
    fn word(&mut self, radix: u32) -> Option<u32> {
        if !(self.at(0) as char).is_digit(radix) {
            return None;
        }
        if radix == 16 && self.hex_prefix() && self.at(2).is_ascii_hexdigit() {
            self.pos += 2;
        }
        let mut value = 0u32;
        while let Some(d) = (self.at(0) as char).to_digit(radix) {
            value = value
                .saturating_mul(radix)
                .saturating_add(d)
                .min(i32::MAX as u32);
            self.pos += 1;
        }
        Some(value)
    }
}

unsafe fn parse4<C: Copy + Into<u32>>(
    src: *const C,
    strict: u32,
    term: *mut *const C,
    address: *mut [u8; 4],
    port: *mut u16,
    ex: bool,
) -> NTSTATUS {
    if src.is_null() || address.is_null() || (ex && port.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut s = Cursor::new(src, 32);
    let result = s.ipv4(strict as u8 != 0);
    if !term.is_null() {
        term.write_unaligned(src.add(s.pos));
    }
    let Some(ip) = result else {
        return STATUS_INVALID_PARAMETER;
    };
    address.write_unaligned(ip);
    if s.eat(b':') {
        let Some(number) = s.port() else {
            if !term.is_null() {
                term.write_unaligned(src.add(s.pos));
            }
            return STATUS_INVALID_PARAMETER;
        };
        if ex {
            port.write_unaligned(number);
        }
    }
    if term.is_null() && s.at(0) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    STATUS_SUCCESS
}

unsafe fn parse6<C: Copy + Into<u32>>(
    src: *const C,
    term: *mut *const C,
    address: *mut [u8; 16],
    scope: *mut u32,
    port: *mut u16,
    ex: bool,
) -> NTSTATUS {
    if src.is_null() || address.is_null() || (ex && (scope.is_null() || port.is_null())) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut s = Cursor::new(src, 128);
    let addr = address.cast::<u8>();
    let set_end = |pos| {
        if !term.is_null() {
            term.write_unaligned(src.add(pos));
        }
    };
    let mut used = 0usize;
    let mut ipv4 = 0;
    let mut gap = None;
    let mut too_big = false;
    let mut hex_tail = false;
    // Commit completed components as they are read. Wine and Windows leave
    // those bytes visible when a later component or the suffix is invalid.
    let bracket = ex && s.eat(b'[');
    if s.at(0) == b':' {
        if s.at(1) != b':' {
            set_end(s.pos);
            return STATUS_INVALID_PARAMETER;
        }
        s.pos += 1;
        addr.cast::<u16>().write_unaligned(0);
    }
    loop {
        if ipv4 == 0 && s.at(0) == b':' {
            if gap.is_some() {
                set_end(s.pos);
                return STATUS_INVALID_PARAMETER;
            }
            s.pos += 1;
            gap = Some(used);
            if used == 14 || !s.at(0).is_ascii_hexdigit() {
                break;
            }
        }
        let start = s.pos;
        if ipv4 == 0 && used <= if gap.is_some() { 10 } else { 12 } {
            if s.word(10).is_some() && s.at(0) == b'.' {
                ipv4 = 1;
            }
            s.pos = start;
        }
        if ipv4 != 0 {
            let Some(value) = s.word(10) else {
                set_end(s.pos);
                return STATUS_INVALID_PARAMETER;
            };
            if s.pos - start > 3 || value > 255 {
                too_big = true;
            } else {
                if s.at(0) != b'.' && (ipv4 < 4 || (used < 15 && gap.is_none())) {
                    set_end(s.pos);
                    return STATUS_INVALID_PARAMETER;
                }
                addr.add(used).write(value as u8);
                used += 1;
            }
            if ipv4 == 4 || s.at(0) != b'.' {
                break;
            }
            ipv4 += 1;
        } else {
            let prefixed = s.hex_prefix();
            let Some(value) = s.word(16) else {
                set_end(s.pos);
                return STATUS_INVALID_PARAMETER;
            };
            if prefixed {
                set_end(start + 1);
                if used < 14 && gap.is_none() {
                    return STATUS_INVALID_PARAMETER;
                }
                addr.add(used)
                    .cast::<u16>()
                    .write_unaligned((value as u16).to_be());
                used += 2;
                hex_tail = true;
                break;
            }
            if s.at(0) != b':' && used < 14 && gap.is_none() {
                set_end(s.pos);
                return STATUS_INVALID_PARAMETER;
            }
            if s.pos - start > 4 {
                too_big = true;
            } else {
                addr.add(used)
                    .cast::<u16>()
                    .write_unaligned((value as u16).to_be());
            }
            used += 2;
            if s.at(0) != b':' || (gap.is_some() && s.at(1) == b':') {
                break;
            }
        }
        if used == if gap.is_some() { 14 } else { 16 } {
            break;
        }
        if too_big {
            return STATUS_INVALID_PARAMETER;
        }
        s.pos += 1;
    }
    if !hex_tail {
        set_end(s.pos);
    }
    if too_big {
        return STATUS_INVALID_PARAMETER;
    }
    if let Some(start) = gap {
        std::ptr::copy(addr.add(start), addr.add(16 - (used - start)), used - start);
        addr.add(start).write_bytes(0, 16 - used);
    } else if used < 16 {
        return STATUS_INVALID_PARAMETER;
    }
    let mut scope_id = 0;
    let mut number = 0;
    if ex {
        if hex_tail {
            return STATUS_INVALID_PARAMETER;
        }
        if s.eat(b'%') {
            let Some(id) = s.component(true) else {
                return STATUS_INVALID_PARAMETER;
            };
            scope_id = id;
        }
        if bracket {
            if !s.eat(b']') {
                return STATUS_INVALID_PARAMETER;
            }
            if s.eat(b':') {
                let Some(value) = s.port() else {
                    return STATUS_INVALID_PARAMETER;
                };
                number = value;
            }
        }
    }
    if term.is_null() && s.at(0) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if ex {
        scope.write_unaligned(scope_id);
        port.write_unaligned(number);
    }
    STATUS_SUCCESS
}

fn format6(ip: [u8; 16], scope: u32, port: u16) -> String {
    let words = Ipv6Addr::from(ip).segments();
    let dotted = (words[5] == 0x5efe && words[4] & !0x0200 == 0)
        || (words[..4] == [0; 4]
            && words[6] != 0
            && matches!((words[4], words[5]), (0, 0) | (0, 0xffff) | (0xffff, 0)));
    let end = if dotted { 6 } else { 8 };
    let (mut gap, mut len) = (end, 1);
    let mut i = 0;
    while i < end {
        let start = i;
        while i < end && words[i] == 0 {
            i += 1;
        }
        if i - start > len {
            gap = start;
            len = i - start;
        }
        i += 1;
    }
    let mut text = String::with_capacity(64);
    if port != 0 {
        text.push('[');
    }
    i = 0;
    while i < end {
        if i == gap {
            text.push(':');
            i += len;
            if i == end {
                text.push(':');
            }
        } else {
            if i != 0 {
                text.push(':');
            }
            let _ = write!(text, "{:x}", words[i]);
            i += 1;
        }
    }
    if dotted {
        if !text.ends_with(':') {
            text.push(':');
        }
        let _ = write!(text, "{}", Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15]));
    }
    if scope != 0 {
        let _ = write!(text, "%{scope}");
    }
    if port != 0 {
        let _ = write!(text, "]:{}", u16::from_be(port));
    }
    text
}

unsafe fn write_ip<C: From<u8>>(text: &str, dst: *mut C, size: *mut u32) -> NTSTATUS {
    if dst.is_null() || size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let cap = size.read_unaligned();
    let need = text.len() as u32 + 1;
    size.write_unaligned(need);
    if cap < need {
        return STATUS_INVALID_PARAMETER;
    }
    for (i, ch) in text.bytes().chain([0]).enumerate() {
        dst.add(i).write_unaligned(C::from(ch));
    }
    STATUS_SUCCESS
}

unsafe fn format4<C: From<u8>>(
    addr: *const [u8; 4],
    port: u32,
    dst: *mut C,
    size: *mut u32,
) -> NTSTATUS {
    if addr.is_null() || dst.is_null() || size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut text = Ipv4Addr::from(addr.read_unaligned()).to_string();
    if port as u16 != 0 {
        let _ = write!(text, ":{}", u16::from_be(port as u16));
    }
    write_ip(&text, dst, size)
}

unsafe fn write6<C: From<u8>>(
    addr: *const [u8; 16],
    scope: u32,
    port: u32,
    dst: *mut C,
    size: *mut u32,
) -> NTSTATUS {
    if addr.is_null() || dst.is_null() || size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    write_ip(
        &format6(addr.read_unaligned(), scope, port as u16),
        dst,
        size,
    )
}

pub unsafe extern "win64" fn RtlIpv4StringToAddressA(
    src: *const u8,
    strict: u32,
    term: *mut *const u8,
    address: *mut [u8; 4],
) -> NTSTATUS {
    parse4(src, strict, term, address, null_mut(), false)
}

pub unsafe extern "win64" fn RtlIpv4StringToAddressExA(
    src: *const u8,
    strict: u32,
    address: *mut [u8; 4],
    port: *mut u16,
) -> NTSTATUS {
    parse4(src, strict, null_mut(), address, port, true)
}

pub unsafe extern "win64" fn RtlIpv4AddressToStringA(
    address: *const [u8; 4],
    dst: *mut u8,
) -> *mut u8 {
    let mut n = 16;
    if format4(address, 0, dst, &mut n) == STATUS_SUCCESS {
        dst.add(n as usize - 1)
    } else {
        dst.wrapping_sub(1)
    }
}

pub unsafe extern "win64" fn RtlIpv4AddressToStringExA(
    address: *const [u8; 4],
    port: u32,
    dst: *mut u8,
    size: *mut u32,
) -> NTSTATUS {
    format4(address, port, dst, size)
}

pub unsafe extern "win64" fn RtlIpv6StringToAddressA(
    src: *const u8,
    term: *mut *const u8,
    address: *mut [u8; 16],
) -> NTSTATUS {
    parse6(src, term, address, null_mut(), null_mut(), false)
}

pub unsafe extern "win64" fn RtlIpv6StringToAddressExA(
    src: *const u8,
    address: *mut [u8; 16],
    scope: *mut u32,
    port: *mut u16,
) -> NTSTATUS {
    parse6(src, null_mut(), address, scope, port, true)
}

pub unsafe extern "win64" fn RtlIpv6AddressToStringA(
    address: *const [u8; 16],
    dst: *mut u8,
) -> *mut u8 {
    let mut n = 46;
    if address.is_null() || dst.is_null() {
        return dst.wrapping_sub(1);
    }
    dst.add(45).write_unaligned(0);
    if write6(address, 0, 0, dst, &mut n) == STATUS_SUCCESS {
        dst.add(n as usize - 1)
    } else {
        dst.wrapping_sub(1)
    }
}

pub unsafe extern "win64" fn RtlIpv6AddressToStringExA(
    address: *const [u8; 16],
    scope: u32,
    port: u32,
    dst: *mut u8,
    size: *mut u32,
) -> NTSTATUS {
    write6(address, scope, port, dst, size)
}

pub unsafe extern "win64" fn RtlIpv4StringToAddressW(
    src: *const u16,
    strict: u32,
    term: *mut *const u16,
    address: *mut [u8; 4],
) -> NTSTATUS {
    parse4(src, strict, term, address, null_mut(), false)
}

pub unsafe extern "win64" fn RtlIpv4StringToAddressExW(
    src: *const u16,
    strict: u32,
    address: *mut [u8; 4],
    port: *mut u16,
) -> NTSTATUS {
    parse4(src, strict, null_mut(), address, port, true)
}

pub unsafe extern "win64" fn RtlIpv4AddressToStringW(
    address: *const [u8; 4],
    dst: *mut u16,
) -> *mut u16 {
    let mut n = 16;
    if format4(address, 0, dst, &mut n) == STATUS_SUCCESS {
        dst.add(n as usize - 1)
    } else {
        dst.wrapping_sub(1)
    }
}

pub unsafe extern "win64" fn RtlIpv4AddressToStringExW(
    address: *const [u8; 4],
    port: u32,
    dst: *mut u16,
    size: *mut u32,
) -> NTSTATUS {
    format4(address, port, dst, size)
}

pub unsafe extern "win64" fn RtlIpv6StringToAddressW(
    src: *const u16,
    term: *mut *const u16,
    address: *mut [u8; 16],
) -> NTSTATUS {
    parse6(src, term, address, null_mut(), null_mut(), false)
}

pub unsafe extern "win64" fn RtlIpv6StringToAddressExW(
    src: *const u16,
    address: *mut [u8; 16],
    scope: *mut u32,
    port: *mut u16,
) -> NTSTATUS {
    parse6(src, null_mut(), address, scope, port, true)
}

pub unsafe extern "win64" fn RtlIpv6AddressToStringW(
    address: *const [u8; 16],
    dst: *mut u16,
) -> *mut u16 {
    let mut n = 46;
    if address.is_null() || dst.is_null() {
        return dst;
    }
    dst.add(45).write_unaligned(0);
    if write6(address, 0, 0, dst, &mut n) == STATUS_SUCCESS {
        dst.add(n as usize - 1)
    } else {
        dst
    }
}

pub unsafe extern "win64" fn RtlIpv6AddressToStringExW(
    address: *const [u8; 16],
    scope: u32,
    port: u32,
    dst: *mut u16,
    size: *mut u32,
) -> NTSTATUS {
    write6(address, scope, port, dst, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_strictness_terminators_and_failure_outputs() {
        unsafe {
            let mut ip = [0xab; 4];
            let mut term = std::ptr::null();
            let src = b"010.0x20.513!\0";
            assert_eq!(
                RtlIpv4StringToAddressA(src.as_ptr(), 0, &mut term, &mut ip),
                STATUS_SUCCESS
            );
            assert_eq!(ip, [8, 32, 2, 1]);
            assert_eq!(term, src.as_ptr().add(12));
            assert_eq!(
                RtlIpv4StringToAddressA(src.as_ptr(), 0xff01, &mut term, &mut ip),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(term, src.as_ptr().add(1));
            assert_eq!(ip, [8, 32, 2, 1]);
            let mut port = 0xdead;
            assert_eq!(
                RtlIpv4StringToAddressExA(b"1.2.3.4:65536\0".as_ptr(), 1, &mut ip, &mut port),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((ip, port), ([1, 2, 3, 4], 0xdead));
            assert_eq!(
                RtlIpv4StringToAddressExA(b"1.2.3.4:0x50\0".as_ptr(), 1, &mut ip, &mut port),
                STATUS_SUCCESS
            );
            assert_eq!(port, 80u16.to_be());
            let mut size = 10;
            let mut buf = [0xa5u8; 12];
            assert_eq!(
                RtlIpv4AddressToStringExA(&ip, port as u32, buf.as_mut_ptr(), &mut size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(size, 11);
            assert_eq!(buf, [0xa5; 12]);
            assert_eq!(
                RtlIpv4AddressToStringExA(&ip, port as u32, buf.as_mut_ptr(), &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(&buf[..11], b"1.2.3.4:80\0");
        }
    }

    #[test]
    fn scoped_ipv6_and_embedded_ipv4_roundtrip_on_odd_wide_buffers() {
        unsafe {
            let mut raw = [0xa5u8; 140];
            let text = "[fe80::1%17]:443";
            let name = raw.as_mut_ptr().add(1).cast::<u16>();
            for (i, u) in text.encode_utf16().chain([0]).enumerate() {
                name.add(i).write_unaligned(u);
            }
            let mut ip = [0; 16];
            let mut scope = 0;
            let mut port = 0;
            assert_eq!(
                RtlIpv6StringToAddressExW(name, &mut ip, &mut scope, &mut port),
                STATUS_SUCCESS
            );
            assert_eq!((scope, port), (17, 443u16.to_be()));
            let mut cap = 65;
            assert_eq!(
                RtlIpv6AddressToStringExW(&ip, scope, port as u32, name, &mut cap),
                STATUS_SUCCESS
            );
            assert_eq!(cap as usize, text.len() + 1);
            assert!(text
                .encode_utf16()
                .chain([0])
                .enumerate()
                .all(|(i, c)| name.add(i).read_unaligned() == c));
            assert_eq!((raw[0], raw[139]), (0xa5, 0xa5));
            let src = b"::ffff:192.0.2.1%99\0";
            let mut stop = std::ptr::null();
            assert_eq!(
                RtlIpv6StringToAddressA(src.as_ptr(), &mut stop, &mut ip),
                STATUS_SUCCESS
            );
            assert_eq!(stop.read(), b'%');
            let mut formatted = [0xa5; 46];
            let end = RtlIpv6AddressToStringA(&ip, formatted.as_mut_ptr());
            assert_eq!(end, formatted.as_mut_ptr().add(16));
            assert_eq!(&formatted[..17], b"::ffff:192.0.2.1\0");
            assert_eq!(formatted[45], 0);
            assert_eq!(
                RtlIpv6StringToAddressExA(b"[::1]:080\0".as_ptr(), &mut ip, &mut scope, &mut port),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((scope, port), (17, 443u16.to_be()));
            assert_eq!(ip, Ipv6Addr::LOCALHOST.octets());
        }
    }
}
