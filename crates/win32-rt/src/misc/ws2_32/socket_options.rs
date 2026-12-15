//! Integer, linger, timeout and control-message options. Layouts, widths
//! and short-buffer behavior follow Wine 12.0-rc2 dlls/ws2_32/{socket,
//! tests/sock}.c, server/sock.c and dlls/ntdll/unix/socket.c. Copyright (C)
//! 1993-1997 John Brezak, Erik Bos, Alex Korobka, 1999 Marcus Meissner,
//! Ove Kåven, 2001 Stefan Leichter, 2002 Martin Wilck, 2004 Hans Leidekker,
//! 2005 Thomas Kho, 2006-2008 Kai Blin, 2008 Jeff Zaroyko, 2017 Dmitry
//! Timoshkov and 2021 Zebediah Figura for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::misc::mswsock::storage::{read, readable, writable};
use std::mem::{size_of, MaybeUninit};

const SOL: i32 = 0xffff;
const LINGER: i32 = 0x80;
const DONTLINGER: i32 = !LINGER;
const SNDBUF: i32 = 0x1001;
const RCVBUF: i32 = 0x1002;
const SNDTIMEO: i32 = 0x1005;
const RCVTIMEO: i32 = 0x1006;
const ERROR: i32 = 0x1007;
const TYPE: i32 = 0x1008;
const MAX_MSG_SIZE: i32 = 0x2003;
const PROTOCOL_INFO_A: i32 = 0x2004;
const PROTOCOL_INFO_W: i32 = 0x2005;

// Darwin supplies the ECN bits inside TOS or TCLASS. Keep independent
// Winsock enable flags per address family on the shared endpoint.
#[derive(Clone, Copy, Default)]
pub(super) struct Incoming {
    pub(super) tos: bool,
    pub(super) tclass: bool,
    pub(super) ecn_v4: bool,
    pub(super) ecn_v6: bool,
}

impl Incoming {
    fn option(&mut self, level: i32, name: i32) -> Option<&mut bool> {
        match (level, name) {
            (0, 40) => Some(&mut self.tos),
            (0, 50) => Some(&mut self.ecn_v4),
            (41, 39) => Some(&mut self.tclass),
            (41, 50) => Some(&mut self.ecn_v6),
            _ => None,
        }
    }
}

fn check_control(meta: &SocketMeta, level: i32) -> Result<(), u32> {
    if !matches!(meta.sock_type, libc::SOCK_DGRAM | libc::SOCK_RAW)
        || (level == 41 && meta.family != libc::AF_INET6)
    {
        return Err(WSAEINVAL);
    }
    Ok(())
}

pub(super) unsafe fn native_get<T: Copy>(fd: i32, level: i32, name: i32) -> Result<T, u32> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut len = size_of::<T>() as libc::socklen_t;
    if libc::getsockopt(fd, level, name, value.as_mut_ptr().cast(), &mut len) != 0 {
        return Err(last_errno_wsa());
    }
    if len as usize != size_of::<T>() {
        return Err(WSAENOPROTOOPT);
    }
    Ok(value.assume_init())
}

pub(super) unsafe fn native_set<T>(fd: i32, level: i32, name: i32, value: &T) -> Result<(), u32> {
    if libc::setsockopt(
        fd,
        level,
        name,
        std::ptr::from_ref(value).cast(),
        size_of::<T>() as libc::socklen_t,
    ) != 0
    {
        return Err(last_errno_wsa());
    }
    Ok(())
}

unsafe fn set_linger(meta: &SocketMeta, on: bool, seconds: u16) -> Result<(), u32> {
    // XNU bsd/kern/uipc_socket.c takes ticks for SO_LINGER. Its
    // SO_LINGER_SEC converts to internal signed-short ticks, so verify
    // representability and restore the original ticks on overflow.
    let fd = meta.fd;
    let old = native_get::<libc::linger>(fd, libc::SOL_SOCKET, libc::SO_LINGER)?;
    let value = libc::linger {
        l_onoff: i32::from(on),
        l_linger: seconds.into(),
    };
    native_set(fd, libc::SOL_SOCKET, libc::SO_LINGER_SEC, &value)?;
    let result =
        native_get::<libc::linger>(fd, libc::SOL_SOCKET, libc::SO_LINGER_SEC).and_then(|actual| {
            if (actual.l_onoff != 0) != on || actual.l_linger != value.l_linger {
                Err(WSAEINVAL)
            } else {
                Ok(())
            }
        });
    if result.is_err() {
        if let Err(code) = native_set(fd, libc::SOL_SOCKET, libc::SO_LINGER, &old) {
            log::warn!("ws2_32: restoring SO_LINGER after range error failed, WSA error {code}");
        }
    }
    result
}

unsafe fn load<T: Copy>(value: *const u8, len: i32) -> Result<T, u32> {
    if len < size_of::<T>() as i32 {
        return Err(WSAEFAULT);
    }
    read(value.cast())
}

// Caller checks the socket handle and positive length. Snapshot only the
// bytes this option consumes. Never send an arbitrary guest length to XNU.
pub(super) unsafe fn set(
    s: usize,
    level: i32,
    name: i32,
    value: *const u8,
    len: i32,
) -> Result<(), u32> {
    let sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    let fd = meta.fd;
    match (level, name) {
        (SOL, LINGER | DONTLINGER | 0xff7f) => {
            if meta.sock_type != libc::SOCK_STREAM {
                return Err(WSAENOPROTOOPT);
            }
            if name == LINGER {
                let [on, seconds] = load::<[u16; 2]>(value, len)?;
                set_linger(meta, on != 0, seconds)
            } else {
                let mut flag = [0; 4];
                readable(value, len.min(4) as u32)?;
                std::ptr::copy_nonoverlapping(value, flag.as_mut_ptr(), len.min(4) as usize);
                set_linger(meta, u32::from_ne_bytes(flag) == 0, 0)
            }
        }
        (SOL, SNDBUF | RCVBUF) => {
            let opt = if name == SNDBUF {
                libc::SO_SNDBUF
            } else {
                libc::SO_RCVBUF
            };
            native_set(fd, libc::SOL_SOCKET, opt, &load::<i32>(value, len)?)
        }
        (SOL, SNDTIMEO | RCVTIMEO) => {
            let opt = if name == SNDTIMEO {
                libc::SO_SNDTIMEO
            } else {
                libc::SO_RCVTIMEO
            };
            let ms = load::<u32>(value, len)?;
            let tv = libc::timeval {
                tv_sec: (ms / 1000).into(),
                tv_usec: ((ms % 1000) * 1000) as libc::suseconds_t,
            };
            native_set(fd, libc::SOL_SOCKET, opt, &tv)
        }
        (0, 9) => native_set(
            fd,
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_IF,
            &load::<u32>(value, len)?,
        ),
        (0, 10 | 11) => {
            let v = if len >= 4 {
                read(value.cast::<u32>())?
            } else {
                u32::from(read(value)?)
            };
            if name == 10 {
                let ttl = u8::try_from(v).map_err(|_| WSAEINVAL)?;
                native_set(fd, libc::IPPROTO_IP, libc::IP_MULTICAST_TTL, &ttl)
            } else {
                native_set(
                    fd,
                    libc::IPPROTO_IP,
                    libc::IP_MULTICAST_LOOP,
                    &u8::from(v != 0),
                )
            }
        }
        (0, 12 | 13) => {
            let mreq = load::<libc::ip_mreq>(value, len)?;
            let opt = if name == 12 {
                libc::IP_ADD_MEMBERSHIP
            } else {
                libc::IP_DROP_MEMBERSHIP
            };
            native_set(fd, libc::IPPROTO_IP, opt, &mreq)?;
            if name == 12 {
                meta.shared.record_igmp_add(mreq);
            } else {
                meta.shared.record_igmp_drop(mreq);
            }
            Ok(())
        }
        _ => {
            let mut incoming = meta.shared.incoming.lock().unwrap();
            let mut flags = *incoming;
            let selected = flags.option(level, name).ok_or(WSAENOPROTOOPT)?;
            check_control(meta, level)?;
            *selected = load::<u32>(value, len)? != 0;
            let (proto, option, enabled) = if level == 0 {
                (
                    libc::IPPROTO_IP,
                    libc::IP_RECVTOS,
                    flags.tos || flags.ecn_v4,
                )
            } else {
                (
                    libc::IPPROTO_IPV6,
                    libc::IPV6_RECVTCLASS,
                    flags.tclass || flags.ecn_v6,
                )
            };
            native_set(fd, proto, option, &i32::from(enabled))?;
            *incoming = flags;
            Ok(())
        }
    }
}

pub(super) unsafe fn get(
    s: usize,
    level: i32,
    name: i32,
    out: *mut u8,
    len: *mut i32,
) -> Result<(), u32> {
    let sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    let fd = meta.fd;
    writable(len, 1)?;
    let capacity = len.read_unaligned();
    if capacity <= 0 {
        return Err(WSAEFAULT);
    }
    if level == SOL && matches!(name, PROTOCOL_INFO_A | PROTOCOL_INFO_W) {
        let wide = name == PROTOCOL_INFO_W;
        let bytes = protocol_info_size(wide);
        if out.is_null() || capacity < bytes as i32 {
            len.write_unaligned(bytes as i32);
            return Err(WSAEFAULT);
        }
        writable(out, bytes)?;
        let provider = socket_protocol(meta).ok_or(WSAEPROTONOSUPPORT)?;
        provider.write_info(out, wide);
        return Ok(());
    }
    if level == SOL && matches!(name, bind_options::REUSE | bind_options::EXCLUSIVE) {
        return bind_options::get(meta, name, out, len);
    }
    let short_flag = level == SOL && matches!(name, DONTLINGER | 0xff7f);
    let short_multicast = level == 0 && matches!(name, 10 | 11);
    let mut incoming = *meta.shared.incoming.lock().unwrap();
    let control = incoming.option(level, name);
    if (capacity < 4 || out.is_null()) && !short_flag && !short_multicast {
        if control.is_some() {
            len.write_unaligned(0);
        } else if level == SOL && matches!(name, LINGER | SNDBUF | RCVBUF) && !out.is_null() {
            writable(out, capacity as usize)?;
            out.write_bytes(0, capacity as usize);
        }
        return Err(WSAEFAULT);
    }
    let bytes = if short_multicast && capacity < 4 {
        1
    } else {
        capacity.min(4) as usize
    };
    writable(out, bytes)?;
    let value = match (level, name) {
        (SOL, LINGER | DONTLINGER | 0xff7f) => {
            if meta.sock_type != libc::SOCK_STREAM {
                return Err(WSAENOPROTOOPT);
            }
            let linger = native_get::<libc::linger>(fd, libc::SOL_SOCKET, libc::SO_LINGER_SEC)?;
            if short_flag {
                u32::from(linger.l_onoff == 0)
            } else {
                u32::from(linger.l_onoff != 0) | ((linger.l_linger as u32) << 16)
            }
        }
        (SOL, SNDBUF | RCVBUF) => {
            let opt = if name == SNDBUF {
                libc::SO_SNDBUF
            } else {
                libc::SO_RCVBUF
            };
            native_get::<u32>(fd, libc::SOL_SOCKET, opt)?
        }
        (SOL, SNDTIMEO | RCVTIMEO) => {
            let opt = if name == SNDTIMEO {
                libc::SO_SNDTIMEO
            } else {
                libc::SO_RCVTIMEO
            };
            let tv = native_get::<libc::timeval>(fd, libc::SOL_SOCKET, opt)?;
            (tv.tv_sec as u64 * 1000 + tv.tv_usec as u64 / 1000) as u32
        }
        (SOL, ERROR) => {
            let error = native_get::<i32>(fd, libc::SOL_SOCKET, libc::SO_ERROR)?;
            if error == 0 {
                0
            } else {
                errno_to_wsa(error)
            }
        }
        (SOL, TYPE) => meta.sock_type as u32,
        (SOL, MAX_MSG_SIZE) => 65507,
        (0, 9) => native_get::<u32>(fd, libc::IPPROTO_IP, libc::IP_MULTICAST_IF)?,
        (0, 10 | 11) => {
            let opt = if name == 10 {
                libc::IP_MULTICAST_TTL
            } else {
                libc::IP_MULTICAST_LOOP
            };
            native_get::<u8>(fd, libc::IPPROTO_IP, opt)?.into()
        }
        _ => {
            let enabled = control.ok_or(WSAENOPROTOOPT)?;
            check_control(meta, level)?;
            u32::from(*enabled)
        }
    };
    std::ptr::copy_nonoverlapping(value.to_ne_bytes().as_ptr(), out, bytes);
    len.write_unaligned(if bytes < 4 { 1 } else { 4 });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linger_uses_seconds_restores_unrepresentable_values_and_honors_buffer_width() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let fd = lookup_fd(s).unwrap();
            let mut bytes = [0xa5u8; 6];
            let value = bytes.as_mut_ptr().add(1);
            let mut n = 4;
            value.cast::<[u16; 2]>().write_unaligned([1, 15]);
            assert_eq!(setsockopt(s, SOL, LINGER, value, 4), 0);
            let actual =
                native_get::<libc::linger>(fd, libc::SOL_SOCKET, libc::SO_LINGER_SEC).unwrap();
            assert_eq!((actual.l_onoff, actual.l_linger), (1, 15));

            // Darwin truncates seconds after converting to 16-bit ticks.
            // If a newer kernel accepts the full range, verify it instead.
            value.cast::<[u16; 2]>().write_unaligned([1, u16::MAX]);
            let result = setsockopt(s, SOL, LINGER, value, 4);
            let expected = if result == 0 {
                u16::MAX
            } else {
                assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
                15
            };
            assert_eq!(getsockopt(s, SOL, LINGER, value, &mut n), 0);
            assert_eq!(value.cast::<[u16; 2]>().read_unaligned(), [1, expected]);
            assert_eq!(n, 4);
            value.write(1);
            assert_eq!(setsockopt(s, SOL, DONTLINGER, value, 1), 0);
            n = 2;
            value.cast::<u32>().write_unaligned(0xdead_beef);
            assert_eq!(getsockopt(s, SOL, DONTLINGER, value, &mut n), 0);
            assert_eq!((n, value.cast::<u32>().read_unaligned()), (1, 0xdead_0001));

            for name in [LINGER, SNDBUF, RCVBUF] {
                n = 2;
                value.cast::<u32>().write_unaligned(0xdead_beef);
                assert_eq!(getsockopt(s, SOL, name, value, &mut n), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!((n, value.cast::<u32>().read_unaligned()), (2, 0xdead_0000));
            }
            assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
            assert_eq!(closesocket(s), 0);
            let udp = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            n = 4;
            assert_eq!(getsockopt(udp, SOL, LINGER, value, &mut n), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAENOPROTOOPT as i32);
            assert_eq!(closesocket(udp), 0);
        }
    }

    #[test]
    fn scalar_options_reject_inaccessible_buffers_and_roundtrip_unaligned_timeouts() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let mut storage = [0xa5u8; 10];
            let value = storage.as_mut_ptr().add(1);
            let length = value.add(4).cast::<i32>();
            let invalid = 1usize as *mut u8;
            for name in [
                LINGER,
                DONTLINGER,
                RCVTIMEO,
                SNDTIMEO,
                RCVBUF,
                SNDBUF,
                ERROR,
                TYPE,
                MAX_MSG_SIZE,
                PROTOCOL_INFO_A,
                PROTOCOL_INFO_W,
            ] {
                length.write_unaligned(700);
                assert_eq!(getsockopt(s, SOL, name, invalid, length), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(
                    getsockopt(s, SOL, name, value, invalid.cast()),
                    SOCKET_ERROR
                );
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(value.cast::<u32>().read_unaligned(), 0xa5a5_a5a5);
            }
            for name in [LINGER, DONTLINGER, RCVTIMEO, SNDTIMEO, RCVBUF, SNDBUF] {
                assert_eq!(setsockopt(s, SOL, name, invalid, 4), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            }
            for name in [RCVTIMEO, SNDTIMEO] {
                value.cast::<u32>().write_unaligned(2000);
                assert_eq!(setsockopt(s, SOL, name, value, 4), 0);
                value.write_bytes(0, 4);
                length.write_unaligned(4);
                assert_eq!(getsockopt(s, SOL, name, value, length), 0);
                assert_eq!(
                    (
                        value.cast::<u32>().read_unaligned(),
                        length.read_unaligned()
                    ),
                    (2000, 4)
                );
                assert_eq!(WSAGetLastError(), 0);
            }
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            assert_eq!(closesocket(s), 0);
        }
    }

    #[test]
    fn control_options_share_state_and_keep_ipv4_ecn_distinct_from_tos() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            let mut ticket = [0u8; 372];
            assert_eq!(
                WSADuplicateSocketA(s, std::process::id(), ticket.as_mut_ptr()),
                0
            );
            let alias = WSASocketA(-1, -1, -1, ticket.as_ptr().cast(), 0, 1);
            assert_ne!(alias, INVALID_SOCKET);
            let mut value = [0xa5u8; 6];
            let p = value.as_mut_ptr().add(1);
            let mut n = 2;
            assert_eq!(getsockopt(alias, 0, 50, p, &mut n), SOCKET_ERROR);
            assert_eq!((n, WSAGetLastError()), (0, WSAEFAULT as i32));
            assert_eq!(value, [0xa5; 6]);
            assert_eq!(setsockopt(s, 0, 50, p, 3), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            p.cast::<u32>().write_unaligned(1);
            assert_eq!(setsockopt(s, 0, 50, p, 4), 0);
            for (name, enabled) in [(40, 0), (50, 1)] {
                n = 4;
                assert_eq!(getsockopt(alias, 0, name, p, &mut n), 0);
                assert_eq!((p.cast::<u32>().read_unaligned(), n), (enabled, 4));
            }
            // Build a local Darwin ancillary record, including ECN=2.
            let mut control = [0u32; 4];
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(1);
            let hdr = libc::CMSG_FIRSTHDR(&msg);
            (*hdr).cmsg_level = libc::IPPROTO_IP;
            (*hdr).cmsg_type = libc::IP_RECVTOS;
            (*hdr).cmsg_len = libc::CMSG_LEN(1);
            libc::CMSG_DATA(hdr).write(0x2e);
            let mut result = [0xa5u8; 50];
            let out = result.as_mut_ptr().add(1);
            let meta = lookup_meta(alias).unwrap();
            let flags = *meta.shared.incoming.lock().unwrap();
            assert_eq!(
                translate_posix_cmsg_to_win(&msg, out, 48, flags),
                (24, false, 0)
            );
            assert_eq!(out.cast::<WsaCmsgHdr>().read_unaligned().cmsg_type, 50);
            assert_eq!(out.add(16).cast::<u32>().read_unaligned(), 2);

            assert_eq!(setsockopt(alias, 0, 40, p, 4), 0);
            let flags = *meta.shared.incoming.lock().unwrap();
            assert_eq!(
                translate_posix_cmsg_to_win(&msg, out, 48, flags),
                (48, false, 0)
            );
            assert_eq!(out.cast::<WsaCmsgHdr>().read_unaligned().cmsg_type, 3);
            assert_eq!(out.add(16).cast::<u32>().read_unaligned(), 0x2e);
            assert_eq!(
                out.add(24).cast::<WsaCmsgHdr>().read_unaligned().cmsg_type,
                50
            );
            assert_eq!(out.add(40).cast::<u32>().read_unaligned(), 2);
            assert_eq!((result[0], result[49]), (0xa5, 0xa5));
            p.cast::<u32>().write_unaligned(0);
            assert_eq!(setsockopt(s, 0, 50, p, 4), 0);
            assert_eq!(getsockopt(s, 0, 40, p, &mut n), 0);
            assert_eq!(p.cast::<u32>().read_unaligned(), 1);
            assert_eq!(closesocket(s), 0);
            assert_eq!(closesocket(alias), 0);
        }
    }

    #[test]
    fn multicast_membership_rejects_short_or_invalid_inputs_without_recording() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_ne!(s, INVALID_SOCKET);
            let mut mreq_bytes = [0xa5u8; 10];
            // Non-multicast group (192.0.2.1) with synthetic interface (192.0.2.55).
            mreq_bytes[1..5].copy_from_slice(&[192, 0, 2, 1]);
            mreq_bytes[5..9].copy_from_slice(&[192, 0, 2, 55]);
            let mreq_ptr = mreq_bytes.as_ptr().add(1);
            let invalid = 1usize as *const u8;
            for name in [12, 13] {
                assert_eq!(setsockopt(s, 0, name, mreq_ptr, 7), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(setsockopt(s, 0, name, invalid, 8), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(setsockopt(s, 0, name, mreq_ptr, 8), SOCKET_ERROR);
                assert_ne!(WSAGetLastError(), 0);
                let mut out = [0u8; 8];
                let mut n = 8;
                assert_eq!(
                    getsockopt(s, 0, name, out.as_mut_ptr(), &mut n),
                    SOCKET_ERROR
                );
                assert_eq!(WSAGetLastError(), WSAENOPROTOOPT as i32);
            }
            assert!(!lookup_meta(s).unwrap().shared.has_igmp_memberships());
            assert_eq!((mreq_bytes[0], mreq_bytes[9]), (0xa5, 0xa5));
            assert_eq!(closesocket(s), 0);
        }
    }
}
