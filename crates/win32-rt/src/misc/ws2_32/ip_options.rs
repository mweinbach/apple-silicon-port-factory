//! IP option numbers, defaults and buffer sizes follow Wine 12.0-rc2
//! include/ws2ipdef.h, dlls/ws2_32/{socket,tests/sock}.c, server/sock.c
//! and dlls/ntdll/unix/socket.c. Copyright (C) 1993-1997 John Brezak,
//! Erik Bos, Alex Korobka, 1999 Marcus Meissner, Ove Kåven, 2001 Stefan
//! Leichter, 2002 Martin Wilck, 2004 Hans Leidekker, 2005 Thomas Kho,
//! 2006-2008 Kai Blin, 2008 Jeff Zaroyko, 2017 Dmitry Timoshkov and
//! 2021 Zebediah Figura for CodeWeavers. LGPL-2.1-or-later.
//!
//! Darwin expects a native int for these options, including when Winsock
//! callers use a one-byte flag. Keep the host and guest lengths independent.
use super::*;
use crate::misc::mswsock::storage::{readable, writable};

// <netinet6/in6.h> under __APPLE_USE_RFC_3542 on macOS and iOS.
// libc exports IP_DONTFRAG but lacks the corresponding IPv6 constant.
const IPV6_DONTFRAG: i32 = 62;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Width {
    // Win32 insists on a full DWORD in both directions.
    Dword,
    // TCP_NODELAY and certain Boolean options only read/write the low byte.
    Byte,
    // One-byte results in short buffers, DWORD results otherwise.
    Flexible,
    // Short gets fill available bytes, but report one (SO_BROADCAST).
    Flag,
}

#[derive(Clone, Copy)]
pub(super) struct IpOption {
    level: i32,
    name: i32,
    width: Width,
    boolean: bool,
}

pub(super) fn option(level: i32, optname: i32) -> Option<IpOption> {
    use Width::*;
    let (name, width, boolean) = match (level, optname) {
        (0xffff, 0x0008) => (libc::SO_KEEPALIVE, Byte, true),
        (0xffff, 0x0010) => (libc::SO_DONTROUTE, Byte, true),
        (0xffff, 0x0020) => (libc::SO_BROADCAST, Flag, true),
        (0xffff, 0x0100) => (libc::SO_OOBINLINE, Flag, true),
        (0, 3) => (libc::IP_TOS, Flexible, false),
        (0, 4) => (libc::IP_TTL, Flexible, false),
        (0, 14) => (libc::IP_DONTFRAG, Flexible, true),
        (0, 19) => (libc::IP_PKTINFO, Dword, true),
        (0, 21) => (libc::IP_RECVTTL, Dword, true),
        (6, 1) => (libc::TCP_NODELAY, Byte, true),
        (6, 3) => (libc::TCP_KEEPALIVE, Dword, false),
        (6, 16) => (libc::TCP_KEEPCNT, Dword, false),
        (6, 17) => (libc::TCP_KEEPINTVL, Dword, false),
        (41, 4) => (libc::IPV6_UNICAST_HOPS, Flexible, false),
        (41, 9) => (libc::IPV6_MULTICAST_IF, Dword, false),
        (41, 10) => (libc::IPV6_MULTICAST_HOPS, Flexible, false),
        (41, 11) => (libc::IPV6_MULTICAST_LOOP, Flexible, true),
        (41, 14) => (IPV6_DONTFRAG, Flexible, true),
        (41, 19) => (libc::IPV6_RECVPKTINFO, Dword, true),
        (41, 21) => (libc::IPV6_RECVHOPLIMIT, Dword, true),
        (41, 27) => (libc::IPV6_V6ONLY, Byte, true),
        _ => return None,
    };
    let level = match level {
        0xffff => libc::SOL_SOCKET,
        0 => libc::IPPROTO_IP,
        6 => libc::IPPROTO_TCP,
        _ => libc::IPPROTO_IPV6,
    };
    Some(IpOption {
        level,
        name,
        width,
        boolean,
    })
}

impl IpOption {
    unsafe fn read(&self, fd: i32) -> Result<i32, u32> {
        let mut result = 0i32;
        let mut size = 4;
        if libc::getsockopt(
            fd,
            self.level,
            self.name,
            (&mut result as *mut i32).cast(),
            &mut size,
        ) != 0
        {
            return Err(last_errno_wsa());
        }
        if size != 4 {
            return Err(WSAENOPROTOOPT);
        }
        Ok(if self.boolean {
            i32::from(result != 0)
        } else {
            result
        })
    }

    unsafe fn write(&self, fd: i32, value: i32) -> Result<(), u32> {
        if libc::setsockopt(
            fd,
            self.level,
            self.name,
            std::ptr::from_ref(&value).cast(),
            4,
        ) != 0
        {
            return Err(last_errno_wsa());
        }
        // Darwin can accept IPV6_DONTFRAG and silently leave it disabled on
        // TCP. Reject that case instead of reporting a change we cannot make.
        if self.level == libc::IPPROTO_IPV6 && self.name == IPV6_DONTFRAG && self.read(fd)? != value
        {
            return Err(WSAENOPROTOOPT);
        }
        Ok(())
    }

    pub(super) unsafe fn get(&self, s: usize, value: *mut u8, len: *mut i32) -> Result<(), u32> {
        let sockets = SOCKETS.lock().unwrap();
        let fd = sockets.get(&s).ok_or(WSAENOTSOCK)?.fd;
        writable(len, 1)?;
        let capacity = len.read_unaligned();
        if capacity <= 0 {
            return Err(WSAEFAULT);
        }
        if self.width == Width::Dword && (capacity < 4 || value.is_null()) {
            len.write_unaligned(0);
            return Err(WSAEFAULT);
        }
        let count = match self.width {
            Width::Byte => 1,
            Width::Flexible if capacity < 4 => 1,
            _ => capacity.min(4) as usize,
        };
        writable(value, count)?;
        let bytes = self.read(fd)?.to_ne_bytes();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), value, count);
        len.write_unaligned(if count < 4 { 1 } else { 4 });
        Ok(())
    }

    pub(super) unsafe fn set(&self, s: usize, value: *const u8, len: i32) -> Result<(), u32> {
        let sockets = SOCKETS.lock().unwrap();
        let fd = sockets.get(&s).ok_or(WSAENOTSOCK)?.fd;
        if len <= 0 || (len < 4 && self.width == Width::Dword) {
            return Err(WSAEFAULT);
        }
        let count = if self.width == Width::Byte {
            1
        } else {
            len.min(4) as u32
        };
        readable(value, count)?;
        let mut bytes = [0u8; 4];
        std::ptr::copy_nonoverlapping(value, bytes.as_mut_ptr(), count as usize);
        let mut next = i32::from_ne_bytes(bytes);
        if self.boolean {
            next = i32::from(next != 0);
        }
        if self.level == libc::IPPROTO_TCP && self.name == libc::TCP_KEEPCNT && next as u32 > 255 {
            return Err(WSAEINVAL);
        }
        self.write(fd, next)
    }
}

/// SIO_KEEPALIVE_VALS supplies milliseconds, Darwin takes whole seconds.
/// Keep the three related options together and roll back partial changes.
pub(super) unsafe fn keepalive(s: usize, values: WinTcpKeepalive) -> Result<(), u32> {
    let sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    if meta.sock_type != libc::SOCK_STREAM {
        return Err(WSAEOPNOTSUPP);
    }
    let fd = meta.fd;
    let on = option(0xffff, 8).unwrap();
    if values.onoff == 0 {
        return on.write(fd, 0);
    }
    // Round to the nearest second, widening before addition.
    let seconds = |ms: u32| ((u64::from(ms) + 500) / 1000).max(1) as i32;
    let idle = option(6, 3).unwrap();
    let interval = option(6, 17).unwrap();
    let changes = [
        (idle, seconds(values.keepalivetime), idle.read(fd)?),
        (
            interval,
            seconds(values.keepaliveinterval),
            interval.read(fd)?,
        ),
        (on, 1, on.read(fd)?),
    ];
    for (i, (opt, value, _)) in changes.iter().enumerate() {
        if let Err(code) = opt.write(fd, *value) {
            for (prior, _, old) in changes[..i].iter().rev() {
                if let Err(restore) = prior.write(fd, *old) {
                    log::warn!(
                        "ws2_32: failed to restore keepalive option {}: {restore}",
                        prior.name
                    );
                }
            }
            return Err(code);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unbound_udp_ip_options_have_real_values_and_win32_widths() {
        unsafe {
            for (af, level) in [(AF_INET, 0), (AF_INET6, 41)] {
                let s = socket(af.into(), libc::SOCK_DGRAM, libc::IPPROTO_UDP);
                assert_ne!(s, INVALID_SOCKET);
                let mut out = [0xa5u8; 6];
                let mut size = [0xb6u8; 6];
                let len = size.as_mut_ptr().add(1).cast::<i32>();
                let data = out.as_mut_ptr().add(1);
                len.write_unaligned(4);
                assert_eq!(getsockopt(s, level, 14, data, len), 0);
                assert_eq!(data.cast::<u32>().read_unaligned(), 0);
                data.cast::<u32>().write_unaligned(0x100);
                assert_eq!(setsockopt(s, level, 14, data, 4), 0);
                assert_eq!(getsockopt(s, level, 14, data, len), 0);
                assert_eq!(data.cast::<u32>().read_unaligned(), 1);
                assert_eq!(len.read_unaligned(), 4);
                data.write(0);
                assert_eq!(setsockopt(s, level, 14, data, 1), 0);
                len.write_unaligned(2);
                out.fill(0xa5);
                assert_eq!(getsockopt(s, level, 14, data, len), 0);
                assert_eq!(len.read_unaligned(), 1);
                assert_eq!(out, [0xa5, 0, 0xa5, 0xa5, 0xa5, 0xa5]);
                assert_eq!((size[0], size[5]), (0xb6, 0xb6));
                assert_eq!(setsockopt(s, level, 14, data, 0), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                let full = if af == AF_INET { 21 } else { 9 };
                assert_eq!(setsockopt(s, level, full, data, 1), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(getsockopt(s, level, full, data, len), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(len.read_unaligned(), 0);
                let loopback = libc::if_nametoindex(c"lo0".as_ptr()) as i32;
                assert!(loopback > 0);
                let cases: &[(i32, i32)] = if af == AF_INET {
                    &[(21, 1), (21, 0)]
                } else {
                    &[(4, 37), (9, loopback), (10, 7), (11, 0), (11, 1)]
                };
                for &(opt, value) in cases {
                    len.write_unaligned(4);
                    data.cast::<i32>().write_unaligned(value);
                    assert_eq!(setsockopt(s, level, opt, data, 4), 0);
                    out.fill(0xa5);
                    assert_eq!(getsockopt(s, level, opt, data, len), 0);
                    assert_eq!(data.cast::<i32>().read_unaligned(), value);
                    assert_eq!(len.read_unaligned(), 4);
                    assert_eq!((out[0], out[5]), (0xa5, 0xa5));
                }
                assert_eq!(closesocket(s), 0);
            }
        }
    }

    #[test]
    fn dont_fragment_reports_native_tcp_behavior() {
        unsafe {
            for (af, level) in [(AF_INET, 0), (AF_INET6, 41)] {
                let s = socket(af.into(), libc::SOCK_STREAM, libc::IPPROTO_TCP);
                assert_ne!(s, INVALID_SOCKET);
                let mut value = [0xa5u8; 4];
                let mut len = 4;
                assert_eq!(getsockopt(s, level, 14, value.as_mut_ptr(), &mut len), 0);
                if af == AF_INET {
                    assert_eq!(i32::from_ne_bytes(value), 1);
                }
                for requested in [0i32, 1] {
                    let rc = setsockopt(s, level, 14, requested.to_ne_bytes().as_ptr(), 4);
                    let code = WSAGetLastError();
                    assert_eq!(getsockopt(s, level, 14, value.as_mut_ptr(), &mut len), 0);
                    if i32::from_ne_bytes(value) == requested {
                        assert_eq!(rc, 0);
                    } else {
                        assert_eq!((af, requested), (AF_INET6, 1));
                        assert_eq!((rc, code), (SOCKET_ERROR, WSAENOPROTOOPT as i32));
                    }
                }
                assert_eq!(closesocket(s), 0);
            }
        }
    }

    #[test]
    fn unbound_tcp_keepalive_controls_validate_width_and_match_native_units() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, libc::IPPROTO_TCP);
            assert_ne!(s, INVALID_SOCKET);
            let fd = lookup_fd(s).unwrap();
            let mut raw = [0xa5u8; 6];
            let value = raw.as_mut_ptr().add(1);
            let mut n;
            for (name, seconds) in [(3, 30i32), (16, 7), (17, 9)] {
                value.cast::<i32>().write_unaligned(seconds);
                assert_eq!(setsockopt(s, 6, name, value, 2), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(setsockopt(s, 6, name, value, 4), 0);
                n = 3;
                assert_eq!(getsockopt(s, 6, name, value, &mut n), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(n, 0);
                raw.fill(0xa5);
                n = 4;
                assert_eq!(getsockopt(s, 6, name, value, &mut n), 0);
                assert_eq!(value.cast::<i32>().read_unaligned(), seconds);
                assert_eq!(n, 4);
                assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
            }
            value.cast::<u32>().write_unaligned(256);
            assert_eq!(setsockopt(s, 6, 16, value, 4), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(option(6, 16).unwrap().read(fd), Ok(7));
            let settings = WinTcpKeepalive {
                onoff: 1,
                keepalivetime: 12_499,
                keepaliveinterval: 1_500,
            };
            assert_eq!(keepalive(s, settings), Ok(()));
            assert_eq!(option(6, 3).unwrap().read(fd), Ok(12));
            assert_eq!(option(6, 17).unwrap().read(fd), Ok(2));
            assert_eq!(option(0xffff, 8).unwrap().read(fd), Ok(1));
            assert_eq!(
                keepalive(
                    s,
                    WinTcpKeepalive {
                        onoff: 0,
                        ..settings
                    }
                ),
                Ok(())
            );
            assert_eq!(option(0xffff, 8).unwrap().read(fd), Ok(0));
            for (level, name) in [(6, 1), (0xffff, 8), (0xffff, 16)] {
                raw.fill(0xa5);
                // These options read only the low byte, ignoring the high bits.
                value.write(0);
                assert_eq!(setsockopt(s, level, name, value, 4), 0);
                n = 4;
                assert_eq!(getsockopt(s, level, name, value, &mut n), 0);
                assert_eq!(n, 1);
                assert_eq!(raw, [0xa5, 0, 0xa5, 0xa5, 0xa5, 0xa5]);
                assert_eq!(setsockopt(s, level, name, &1u8, 1), 0);
                assert_eq!(getsockopt(s, level, name, value, &mut n), 0);
                assert_eq!(value.read(), 1);
            }
            assert_eq!(closesocket(s), 0);
        }
    }
}
