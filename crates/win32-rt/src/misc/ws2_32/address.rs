//! Winsock text and binary address conversion, adapted from Wine 12.0-rc2
//! dlls/ws2_32/{protocol.c,tests/protocol.c} and include/{ws2def,ws2bth}.h.
//! Copyright (C) 1993-1997 John Brezak, Erik Bos and Alex Korobka,
//! 2001 Stefan Leichter, 2004 Hans Leidekker, 2005 Marcus Meissner,
//! 2006-2008 Kai Blin. LGPL-2.1-or-later.

use super::*;
use crate::misc::mswsock::storage::{read, readable, string, writable};
use crate::ntdll::{
    RtlIpv4AddressToStringExA, RtlIpv4StringToAddressExW, RtlIpv4StringToAddressW,
    RtlIpv6AddressToStringExA, RtlIpv6StringToAddressExW, RtlIpv6StringToAddressW,
};
use std::ptr::{copy_nonoverlapping, null};

const AF_BTH: u16 = 32;
// SOCKADDR_BTH is packed, even on Win64.
const BTH_SIZE: u32 = 2 + 8 + 16 + 4;

fn family_size(family: i32) -> Option<usize> {
    match u16::try_from(family).ok()? {
        AF_INET => Some(4),
        AF_INET6 => Some(16),
        _ => None,
    }
}

unsafe fn provider(info: *const c_void, wide: bool, family: u16) -> Result<(), u32> {
    if info.is_null() {
        return Ok(());
    }
    let ptr = info.cast::<u8>();
    readable(ptr, protocol_info_size(wide) as u32)?;
    let guid = ptr.add(20).cast::<crate::com::Guid>().read_unaligned();
    let catalog = ptr.add(36).cast::<u32>().read_unaligned();
    if !ordered_protocols()
        .iter()
        .any(|p| p.family == i32::from(family) && p.catalog == catalog && p.provider_guid() == guid)
    {
        return Err(WSAEINVAL);
    }
    Ok(())
}

/// All Windows address strings are ASCII. Stage the result before touching
/// guest output so the caller can safely reuse its input buffer.
unsafe fn copy_text(text: &str, out: *mut u8, wide: bool) -> Result<(), u32> {
    let units = text.len() + 1;
    if wide {
        let dst = out.cast::<u16>();
        writable(dst, units)?;
        for (i, byte) in text.bytes().chain([0]).enumerate() {
            dst.add(i).write_unaligned(u16::from(byte));
        }
    } else {
        writable(out, units)?;
        copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
    }
    Ok(())
}

/// The RTL parser writes each completed group, even when a later suffix
/// makes the address invalid. The terminating pointer must reach the NUL.
pub(super) unsafe fn pton(family: i32, src: *const u8, dst: *mut u8, wide: bool) -> i32 {
    if src.is_null() || dst.is_null() {
        return err(WSAEFAULT, SOCKET_ERROR);
    }
    let Some(bytes) = family_size(family) else {
        return err(WSAEAFNOSUPPORT, SOCKET_ERROR);
    };
    if let Err(code) = writable(dst, bytes) {
        return err(code, SOCKET_ERROR);
    }
    let saved = crate::teb::last_error();
    let text = match string(src, wide) {
        Ok(value) => crate::strings::to_wide_z(&value),
        Err(code) => return err(code, SOCKET_ERROR),
    };
    let mut end = null();
    let status = if bytes == 4 {
        RtlIpv4StringToAddressW(text.as_ptr(), 1, &mut end, dst.cast())
    } else {
        RtlIpv6StringToAddressW(text.as_ptr(), &mut end, dst.cast())
    };
    let ok = status == 0 && end == text.as_ptr().add(text.len() - 1);
    // InetPtonW reports WSAEINVAL on an invalid string. inet_pton leaves
    // the thread error untouched for a syntactically invalid address.
    err(if !ok && wide { WSAEINVAL } else { saved }, i32::from(ok))
}

unsafe fn format_ip(family: u16, src: *const u8, scope: u32, port: u16) -> Result<String, u32> {
    // Include room for the longest scoped IPv6 address with port and NUL.
    let mut buf = [0u8; 80];
    let mut n = buf.len() as u32;
    let status = match family {
        AF_INET => RtlIpv4AddressToStringExA(src.cast(), port.into(), buf.as_mut_ptr(), &mut n),
        AF_INET6 => {
            RtlIpv6AddressToStringExA(src.cast(), scope, port.into(), buf.as_mut_ptr(), &mut n)
        }
        _ => return Err(WSAEAFNOSUPPORT),
    };
    if status != 0 || n == 0 || n as usize > buf.len() {
        return Err(WSAEINVAL);
    }
    Ok(String::from_utf8_lossy(&buf[..n as usize - 1]).into_owned())
}

pub(super) unsafe fn ntop(
    family: i32,
    src: *const u8,
    out: *mut u8,
    size: usize,
    wide: bool,
) -> Result<(), u32> {
    if src.is_null() || out.is_null() {
        return Err(WSAEFAULT);
    }
    let bytes = family_size(family).ok_or(WSAEAFNOSUPPORT)?;
    readable(src, bytes as u32)?;
    let text = format_ip(family as u16, src, 0, 0)?;
    if size <= text.len() {
        return Err(WSAEINVAL);
    }
    copy_text(&text, out, wide)
}

unsafe fn bluetooth(addr: *const u8) -> String {
    // BTH_ADDR occupies 64 bits, only its low 48 bits are significant.
    let [a, b, c, d, e, f] = addr.add(2).cast::<[u8; 6]>().read_unaligned();
    let port = addr.add(26).cast::<u32>().read_unaligned();
    let mut text = format!("({f:02X}:{e:02X}:{d:02X}:{c:02X}:{b:02X}:{a:02X})");
    if port != 0 {
        text.push(':');
        text.push_str(&port.to_string());
    }
    text
}

pub(super) unsafe fn to_string(
    sa: *const u8,
    len: u32,
    info: *const c_void,
    out: *mut u8,
    out_len: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    writable(out_len, 1)?;
    let cap = out_len.read_unaligned();
    if len < 2 {
        return Err(WSAEINVAL);
    }
    let family = read(sa.cast::<u16>())?;
    let bytes = match family {
        AF_INET => 16,
        AF_INET6 => 28,
        AF_BTH => BTH_SIZE,
        _ => return Err(WSAEINVAL),
    };
    if len < bytes {
        return Err(WSAEINVAL);
    }
    readable(sa, bytes)?;
    provider(info, wide, family)?;
    let text = if family == AF_BTH {
        // Microsoft's "Bluetooth and WSAAddressToString" documents this
        // provider-specific minimum and unchanged length on a short buffer.
        if cap < 40 {
            return Err(WSAEFAULT);
        }
        bluetooth(sa)
    } else {
        let port = sa.add(2).cast::<u16>().read_unaligned();
        let (ip, scope) = if family == AF_INET {
            (sa.add(4), 0)
        } else {
            (sa.add(8), sa.add(24).cast::<u32>().read_unaligned())
        };
        format_ip(family, ip, scope, port)?
    };
    let required = text.len() as u32 + 1;
    if out.is_null() || cap < required {
        out_len.write_unaligned(required);
        return Err(WSAEFAULT);
    }
    copy_text(&text, out, wide)?;
    out_len.write_unaligned(required);
    Ok(())
}

pub(super) unsafe fn from_string(
    src: *const u8,
    family: i32,
    info: *const c_void,
    sa: *mut u8,
    len: *mut i32,
    wide: bool,
) -> Result<(), u32> {
    writable(len, 1)?;
    if sa.is_null() {
        return Err(WSAEFAULT);
    }
    if src.is_null() {
        return Err(WSAEINVAL);
    }
    let bytes = family_size(family).ok_or(WSAEINVAL)?;
    let required = if bytes == 4 { 16 } else { 28 };
    provider(info, wide, family as u16)?;
    if len.read_unaligned() < required {
        len.write_unaligned(required);
        return Err(WSAEFAULT);
    }
    writable(sa, required as usize)?;
    let text = crate::strings::to_wide_z(&string(src, wide)?);
    // On invalid syntax Winsock leaves the parsed prefix in the output
    // with family zero. Only a successful conversion updates the length.
    let mut buf = [0u8; 28];
    let ptr = buf.as_mut_ptr();
    let port = ptr.add(2).cast::<u16>();
    let status = if bytes == 4 {
        RtlIpv4StringToAddressExW(text.as_ptr(), 0, ptr.add(4).cast(), port)
    } else {
        RtlIpv6StringToAddressExW(text.as_ptr(), ptr.add(8).cast(), ptr.add(24).cast(), port)
    };
    if status == 0 {
        ptr.cast::<u16>().write_unaligned(family as u16);
    }
    copy_nonoverlapping(ptr, sa, required as usize);
    if status != 0 {
        return Err(WSAEINVAL);
    }
    len.write_unaligned(required);
    Ok(())
}

/// Both built-in providers use big-endian network order.
pub(super) unsafe fn byte_order<T>(s: usize, out: *mut T, value: T) -> i32 {
    if lookup_fd(s).is_none() {
        return err(WSAENOTSOCK, SOCKET_ERROR);
    }
    if let Err(code) = writable(out, 1) {
        return err(code, SOCKET_ERROR);
    }
    out.write_unaligned(value);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn text_conversion_rejects_inaccessible_memory_and_family_aliases() {
        unsafe {
            let mut data = [0xa5u8; 32];
            let bad = 1usize as *mut u8;
            let dst = data.as_mut_ptr().add(1);
            let ipv4 = b"192.0.2.3\0".as_ptr();
            let text = crate::strings::to_wide_z("192.0.2.3");
            for (src, out) in [(bad.cast_const(), dst), (ipv4, bad)] {
                assert_eq!(inet_pton(2, src, out), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert!(inet_ntop(2, src, out, 20).is_null());
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                let mut len = 28;
                assert_eq!(
                    WSAStringToAddressA(src, 2, null_mut(), out, &mut len),
                    SOCKET_ERROR
                );
                assert_eq!((len, WSAGetLastError()), (28, WSAEFAULT as i32));
            }
            assert_eq!(InetPtonW(2, text.as_ptr(), bad), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert!(InetNtopW(2, bad, dst.cast(), 10).is_null());
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(
                WSAAddressToStringW(dst, 16, null_mut(), dst.cast(), bad.cast()),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(inet_pton(0x1_0002, ipv4, dst), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEAFNOSUPPORT as i32);
            assert!(inet_ntop(0x1_0017, ipv4, dst, 20).is_null());
            assert_eq!(WSAGetLastError(), WSAEAFNOSUPPORT as i32);
            assert_eq!(data, [0xa5; 32]);
        }
    }

    #[test]
    fn rtl_prefix_writes_and_explicit_providers_match_winsock() {
        unsafe {
            let mut data = [0xa5u8; 32];
            let dst = data.as_mut_ptr().add(1);
            let address = b"192.0.2.3 trailing\0";
            WSASetLastError(0x1234);
            assert_eq!(inet_pton(2, address.as_ptr(), dst), 0);
            assert_eq!(WSAGetLastError(), 0x1234);
            assert_eq!(&data[1..5], &[192, 0, 2, 3]);
            assert_eq!(
                InetPtonW(2, crate::strings::to_wide_z("192.0.2.999").as_ptr(), dst),
                0
            );
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);

            let mut info = [0xa5u8; 374];
            let proto = info.as_mut_ptr().add(1);
            SOCKET_PROTOCOLS[0].write_info(proto, false);
            let mut len = 28;
            assert_eq!(
                WSAStringToAddressA(address.as_ptr(), 2, proto.cast(), dst, &mut len),
                SOCKET_ERROR
            );
            assert_eq!((len, WSAGetLastError()), (28, WSAEINVAL as i32));
            assert_eq!(&data[1..9], &[0, 0, 0, 0, 192, 0, 2, 3]);
            assert_eq!(&data[9..17], &[0; 8]);
            assert!(data[17..].iter().all(|v| *v == 0xa5));

            let shorthand = b"0x7f.1:010\0";
            assert_eq!(
                WSAStringToAddressA(shorthand.as_ptr(), 2, proto.cast(), dst, &mut len),
                0
            );
            assert_eq!((len, &data[1..9]), (16, &[2, 0, 0, 8, 127, 0, 0, 1][..]));
            let mut buf = [0xa5u8; 20];
            let mut n = 20;
            assert_eq!(
                WSAAddressToStringA(dst, 16, proto.cast(), buf.as_mut_ptr(), &mut n),
                0
            );
            assert_eq!(&buf[..n as usize], b"127.0.0.1:8\0");
            proto.add(36).cast::<u32>().write_unaligned(1004);
            let old = buf;
            assert_eq!(
                WSAAddressToStringA(dst, 16, proto.cast(), buf.as_mut_ptr(), &mut n),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(buf, old);
            assert_eq!((info[0], info[373]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn scoped_isatap_and_packed_bluetooth_addresses_use_windows_text() {
        unsafe {
            let mut storage = [0xa5u8; 32];
            let sa = storage.as_mut_ptr().add(1);
            let mut len = 28;
            let scoped = b"[1111:2222:3333:4444:200:5efe:192.0.2.3%4294967295]:65535\0";
            assert_eq!(
                WSAStringToAddressA(scoped.as_ptr(), 23, null_mut(), sa, &mut len),
                0
            );
            let mut output = [0xa5u8; 82];
            let out = output.as_mut_ptr().add(1);
            let mut n = 80;
            assert_eq!(WSAAddressToStringA(sa, 28, null_mut(), out, &mut n), 0);
            assert_eq!(&output[1..1 + n as usize], scoped);
            sa.cast::<u16>().write_unaligned(AF_BTH);
            sa.add(2)
                .cast::<u64>()
                .write_unaligned(0x1357_0123_4567_89ab);
            sa.add(26).cast::<u32>().write_unaligned(u32::MAX);
            let before = output;
            n = 39;
            assert_eq!(
                WSAAddressToStringA(sa, 30, null_mut(), out, &mut n),
                SOCKET_ERROR
            );
            assert_eq!((n, WSAGetLastError()), (39, WSAEFAULT as i32));
            assert_eq!(output, before);
            n = 40;
            assert_eq!(
                WSAAddressToStringA(sa, 29, null_mut(), out, &mut n),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(WSAAddressToStringA(sa, 30, null_mut(), out, &mut n), 0);
            assert_eq!(
                &output[1..1 + n as usize],
                b"(01:23:45:67:89:AB):4294967295\0"
            );
            sa.add(26).cast::<u32>().write_unaligned(0);
            n = 40;
            assert_eq!(
                WSAAddressToStringW(sa, 30, null_mut(), out.cast(), &mut n),
                0
            );
            assert_eq!(n, 20);
            assert_eq!(crate::strings::from_wide(out.cast()), "(01:23:45:67:89:AB)");
            assert_eq!((storage[0], storage[31]), (0xa5, 0xa5));
            assert_eq!((output[0], output[81]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn byte_order_conversion_validates_socket_and_unaligned_destinations() {
        unsafe {
            for family in [AF_INET, AF_INET6] {
                let s = socket(family.into(), libc::SOCK_DGRAM, 0);
                assert_ne!(s, INVALID_SOCKET);
                let mut data = [0xa5u8; 8];
                let p = data.as_mut_ptr().add(1);
                assert_eq!(WSAHtonl(s, 0x1122_3344, p.cast()), 0);
                assert_eq!(WSAHtons(s, 0x5566, p.add(4).cast()), 0);
                assert_eq!(data, [0xa5, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0xa5]);
                assert_eq!(WSANtohl(s, p.cast::<u32>().read_unaligned(), p.cast()), 0);
                assert_eq!(
                    WSANtohs(s, p.add(4).cast::<u16>().read_unaligned(), p.add(4).cast()),
                    0
                );
                assert_eq!(p.cast::<u32>().read_unaligned(), 0x1122_3344);
                assert_eq!(p.add(4).cast::<u16>().read_unaligned(), 0x5566);
                let before = data;
                assert_eq!(WSAHtonl(s, 1, 1usize as *mut u32), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(closesocket(s), 0);
                assert_eq!(WSANtohs(s, 2, p.cast()), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAENOTSOCK as i32);
                assert_eq!(data, before);
            }
        }
    }
}
