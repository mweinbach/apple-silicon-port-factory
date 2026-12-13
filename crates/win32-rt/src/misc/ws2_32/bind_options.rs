//! Winsock address reuse and exclusivity. Conflict rules and short option
//! widths from Wine 12.0-rc2 server/sock.c, dlls/ws2_32/{socket,tests/sock}.c
//! and include/winsock2.h. Copyright (C) 1993-1997 John Brezak, Erik Bos,
//! Alex Korobka, 1999 Marcus Meissner, Ove Kåven, 2001 Stefan Leichter,
//! 2002 Martin Wilck, 2004 Hans Leidekker, 2005 Thomas Kho, 2006-2008
//! Kai Blin, 2008 Jeff Zaroyko, 2017 Dmitry Timoshkov. LGPL-2.1-or-later.
//!
//! Darwin supports address and port reuse but lacks SO_EXCLUSIVEADDRUSE.
//! Track reservations of guest endpoints in the socket table and keep the
//! native bind as the final authority for all other host conflicts.
use super::*;
use crate::misc::mswsock::storage::{readable, writable};
use std::net::IpAddr;

pub(super) const REUSE: i32 = 4;
pub(super) const EXCLUSIVE: i32 = !REUSE;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Normal,
    Reuse,
    Exclusive,
}

impl Mode {
    fn option(opt: i32) -> Self {
        if opt == REUSE {
            Self::Reuse
        } else {
            Self::Exclusive
        }
    }
}

// WSADuplicateSocket descriptors share these options and the lifetime of
// one endpoint. An accepted socket inherits the flags but does not book a
// second listener reservation, and DisconnectEx reuse starts a new endpoint.
#[derive(Default)]
pub(super) struct Policy {
    mode: Mutex<Mode>,
    endpoint: OnceLock<Reservation>,
}

impl Policy {
    pub(super) fn inherited(&self) -> Self {
        Self {
            mode: Mutex::new(*self.mode.lock().unwrap()),
            endpoint: OnceLock::new(),
        }
    }
}

unsafe fn native_flag(fd: i32, level: i32, option: i32) -> Result<bool, u32> {
    let mut value = 0i32;
    let mut size = 4;
    if libc::getsockopt(
        fd,
        level,
        option,
        (&mut value as *mut i32).cast(),
        &mut size,
    ) != 0
    {
        return Err(last_errno_wsa());
    }
    Ok(value != 0)
}

unsafe fn set_reuse(fd: i32, enable: bool) -> Result<(), u32> {
    let set = |name, flag: bool| {
        let value = i32::from(flag);
        if libc::setsockopt(fd, libc::SOL_SOCKET, name, (&value as *const i32).cast(), 4) != 0 {
            Err(last_errno_wsa())
        } else {
            Ok(())
        }
    };
    // Darwin requires SO_REUSEPORT for multiple consenting binders.
    // If the second operation fails, restore the first option.
    let old = native_flag(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR)?;
    set(libc::SO_REUSEADDR, enable)?;
    if let Err(e) = set(libc::SO_REUSEPORT, enable) {
        if let Err(restore) = set(libc::SO_REUSEADDR, old) {
            log::warn!("ws2_32: restoring SO_REUSEADDR after SO_REUSEPORT failure: {restore}");
        }
        return Err(e);
    }
    Ok(())
}

pub(super) unsafe fn set(s: usize, option: i32, value: *const u8, len: i32) -> Result<(), u32> {
    let len = len.min(4) as u32;
    readable(value, len)?;
    let mut bytes = [0; 4];
    std::ptr::copy_nonoverlapping(value, bytes.as_mut_ptr(), len as usize);
    let enable = u32::from_ne_bytes(bytes) != 0;
    let sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    let mut mode = meta.shared.binding.mode.lock().unwrap();
    let selected = Mode::option(option);
    if enable && *mode != Mode::Normal && *mode != selected {
        return Err(WSAEINVAL);
    }
    if option == REUSE {
        set_reuse(meta.fd, enable)?;
    }
    if enable {
        *mode = selected;
    } else if *mode == selected {
        *mode = Mode::Normal;
    }
    Ok(())
}

pub(super) unsafe fn get(
    meta: &SocketMeta,
    option: i32,
    value: *mut u8,
    len: *mut i32,
) -> Result<(), u32> {
    let count = len.read_unaligned().min(4) as usize;
    writable(value, count)?;
    let enabled = *meta.shared.binding.mode.lock().unwrap() == Mode::option(option);
    let bytes = u32::from(enabled).to_ne_bytes();
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), value, count);
    // A short result reports 1 even for a caller offering two or three
    // bytes. Windows still fills the other bytes within that capacity.
    len.write_unaligned(if count < 4 { 1 } else { 4 });
    Ok(())
}

#[derive(Clone, Copy)]
struct Reservation {
    mode: Mode,
    address: IpAddr,
    port: u16,
    dual_stack: bool,
    kind: i32,
}

impl Reservation {
    unsafe fn new(meta: &SocketMeta, storage: &libc::sockaddr_storage) -> Result<Self, u32> {
        let ptr = std::ptr::from_ref(storage);
        let (address, port, dual_stack) = match storage.ss_family as i32 {
            libc::AF_INET => {
                let sa = ptr.cast::<libc::sockaddr_in>().read_unaligned();
                (
                    IpAddr::V4(Ipv4Addr::from(sa.sin_addr.s_addr.to_ne_bytes())),
                    sa.sin_port,
                    false,
                )
            }
            libc::AF_INET6 if meta.family == libc::AF_INET6 => {
                let sa = ptr.cast::<libc::sockaddr_in6>().read_unaligned();
                let only = native_flag(meta.fd, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY)?;
                (
                    IpAddr::V6(Ipv6Addr::from(sa.sin6_addr.s6_addr)),
                    sa.sin6_port,
                    !only,
                )
            }
            _ => return Err(WSAEAFNOSUPPORT),
        };
        Ok(Self {
            mode: *meta.shared.binding.mode.lock().unwrap(),
            address,
            port: u16::from_be(port),
            dual_stack,
            kind: meta.sock_type,
        })
    }

    fn v4(self) -> Option<Ipv4Addr> {
        match self.address {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(ip) if self.dual_stack && ip.is_unspecified() => {
                (self.mode == Mode::Exclusive).then_some(Ipv4Addr::UNSPECIFIED)
            }
            IpAddr::V6(ip) if self.dual_stack && !ip.is_loopback() => ip.to_ipv4(),
            _ => None,
        }
    }

    fn covers(self, existing: IpAddr, proposed: IpAddr, other: Mode) -> bool {
        existing == proposed
            || (self.mode == Mode::Exclusive && existing.is_unspecified())
            || (other == Mode::Exclusive && proposed.is_unspecified())
    }

    fn conflict(self, proposed: Self) -> Option<u32> {
        if self.kind != proposed.kind || proposed.port == 0 || self.port != proposed.port {
            return None;
        }
        if self.mode == Mode::Reuse && proposed.mode == Mode::Reuse {
            return None;
        }
        // Ordinary UDP sharing follows the native multicast/reuse rules.
        if self.kind != libc::SOCK_STREAM
            && self.mode != Mode::Exclusive
            && proposed.mode != Mode::Exclusive
        {
            return None;
        }
        let existing = if self.address.is_ipv6() == proposed.address.is_ipv6()
            && self.covers(self.address, proposed.address, proposed.mode)
        {
            self.address
        } else {
            let (a, b) = (self.v4()?, proposed.v4()?);
            if !self.covers(a.into(), b.into(), proposed.mode) {
                return None;
            }
            IpAddr::V4(a)
        };
        Some(
            if proposed.mode == Mode::Reuse
                || (self.mode == Mode::Exclusive && existing.is_unspecified())
            {
                WSAEACCES
            } else {
                WSAEADDRINUSE
            },
        )
    }
}

pub(super) unsafe fn bind_socket(
    s: usize,
    storage: &libc::sockaddr_storage,
    len: libc::socklen_t,
) -> Result<(), u32> {
    // Serialize the check and native bind with close, duplication and other
    // explicit binds. Never inspect or enumerate unrelated host sockets.
    let mut sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    if meta.shared.binding.endpoint.get().is_some() {
        return Err(WSAEINVAL);
    }
    let mut request = Reservation::new(meta, storage)?;
    if request.port != 0 {
        let pending = DUP_SOCKETS.lock().unwrap();
        for other in sockets.values().chain(pending.values().map(|(_, m)| m)) {
            if let Some(code) = other
                .shared
                .binding
                .endpoint
                .get()
                .and_then(|r| r.conflict(request))
            {
                return Err(code);
            }
        }
    }
    if libc::bind(meta.fd, std::ptr::from_ref(storage).cast(), len) != 0 {
        return Err(last_errno_wsa());
    }
    if request.port == 0 {
        let mut address: libc::sockaddr_storage = std::mem::zeroed();
        let mut n = std::mem::size_of_val(&address) as libc::socklen_t;
        if libc::getsockname(meta.fd, std::ptr::from_mut(&mut address).cast(), &mut n) != 0 {
            return Err(last_errno_wsa());
        }
        request = Reservation::new(meta, &address)?;
    }
    let shared = meta.shared.clone();
    shared.binding.endpoint.get_or_init(|| request);
    for alias in sockets
        .values_mut()
        .filter(|other| Arc::ptr_eq(&shared, &other.shared))
    {
        alias.bound = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_specific_and_dual_stack_conflicts_follow_winsock() {
        // Exercise the address comparison independently of the host kernel:
        // no listener is bound and no packet is sent.
        let make = |address: IpAddr, mode| Reservation {
            address,
            port: 4317,
            mode,
            dual_stack: true,
            kind: libc::SOCK_STREAM,
        };
        let any = Ipv4Addr::UNSPECIFIED.into();
        let local = Ipv4Addr::LOCALHOST.into();
        let other = Ipv4Addr::new(192, 0, 2, 1).into();
        let any6 = Ipv6Addr::UNSPECIFIED.into();
        let local6 = Ipv6Addr::LOCALHOST.into();
        let mapped = Ipv4Addr::LOCALHOST.to_ipv6_mapped().into();
        use Mode::*;
        let denied = Some(WSAEACCES);
        let in_use = Some(WSAEADDRINUSE);
        for (a, first, b, second, expected) in [
            (any, Exclusive, local, Normal, denied),
            (any6, Exclusive, local, Normal, denied),
            (any, Normal, local, Exclusive, None),
            (any, Exclusive, local, Exclusive, denied),
            (local, Exclusive, any, Normal, None),
            (local, Normal, any, Exclusive, in_use),
            (local, Normal, any6, Exclusive, in_use),
            (local6, Normal, any, Exclusive, None),
            (local6, Exclusive, local, Exclusive, None),
            (mapped, Normal, any, Exclusive, in_use),
            (any6, Exclusive, any, Normal, denied),
            (any6, Normal, any, Exclusive, None),
            (any, Normal, any, Normal, in_use),
            (any6, Normal, any, Normal, None),
            (mapped, Normal, local, Normal, in_use),
            (local, Normal, mapped, Normal, in_use),
            (local, Exclusive, local, Normal, in_use),
            (local, Normal, local, Exclusive, in_use),
            (local, Exclusive, local, Reuse, denied),
            (local, Reuse, local, Reuse, None),
            (local, Exclusive, other, Reuse, None),
        ] {
            assert_eq!(
                make(a, first).conflict(make(b, second)),
                expected,
                "{a} to {b}"
            );
        }
        let mut specific = make(local, Normal);
        let wildcard = make(any6, Exclusive);
        assert_eq!(
            Reservation {
                dual_stack: false,
                ..wildcard
            }
            .conflict(specific),
            None
        );
        specific.port = 0;
        assert_eq!(wildcard.conflict(specific), None);
        specific.port = wildcard.port + 1;
        assert_eq!(wildcard.conflict(specific), None);
        specific.port = wildcard.port;
        specific.kind = libc::SOCK_DGRAM;
        assert_eq!(wildcard.conflict(specific), None);
    }

    unsafe fn read_flag(s: usize, option: i32, expected: u32) {
        for capacity in 1..=5 {
            let mut raw = [0xa5u8; 7];
            let mut length = [0xe3u8; 6];
            let out = raw.as_mut_ptr().add(1);
            let size = length.as_mut_ptr().add(1).cast::<i32>();
            size.write_unaligned(capacity);
            assert_eq!(getsockopt(s, 0xffff, option, out, size), 0);
            assert_eq!(size.read_unaligned(), if capacity < 4 { 1 } else { 4 });
            let count = capacity.min(4) as usize;
            assert_eq!(&raw[1..1 + count], &expected.to_ne_bytes()[..count]);
            assert!(raw[1 + count..].iter().all(|b| *b == 0xa5));
            assert_eq!((raw[0], length[0], length[5]), (0xa5, 0xe3, 0xe3));
        }
    }

    #[test]
    fn unbound_reuse_and_exclusive_flags_are_mutually_exclusive() {
        unsafe {
            for kind in [libc::SOCK_STREAM, libc::SOCK_DGRAM] {
                let s = socket(AF_INET.into(), kind, 0);
                assert_ne!(s, INVALID_SOCKET);
                let fd = lookup_fd(s).unwrap();
                read_flag(s, REUSE, 0);
                read_flag(s, EXCLUSIVE, 0);
                let bytes = [0xa5, 0, 1, 0xa5];
                assert_eq!(setsockopt(s, 0xffff, REUSE, bytes.as_ptr().add(1), 2), 0);
                read_flag(s, REUSE, 1);
                for opt in [libc::SO_REUSEADDR, libc::SO_REUSEPORT] {
                    assert_eq!(native_flag(fd, libc::SOL_SOCKET, opt), Ok(true));
                }
                assert_eq!(setsockopt(s, 0xffff, EXCLUSIVE, &1u8, 1), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
                read_flag(s, EXCLUSIVE, 0);
                assert_eq!(setsockopt(s, 0xffff, REUSE, &0u8, 1), 0);
                assert_eq!(setsockopt(s, 0xffff, EXCLUSIVE, &1u8, 1), 0);
                assert_eq!(setsockopt(s, 0xffff, REUSE, &1u8, 1), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
                read_flag(s, EXCLUSIVE, 1);
                read_flag(s, REUSE, 0);
                for opt in [libc::SO_REUSEADDR, libc::SO_REUSEPORT] {
                    assert_eq!(native_flag(fd, libc::SOL_SOCKET, opt), Ok(false));
                }
                assert_eq!(closesocket(s), 0);
            }
        }
    }

    #[test]
    fn duplicate_records_are_single_use_and_share_one_reservation() {
        unsafe {
            let pid = std::process::id();
            let before = snapshot_guest_sockets().unwrap().len();
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, libc::IPPROTO_TCP);
            assert_ne!(s, INVALID_SOCKET);
            let mut raw = [0xa5; 374];
            let info = raw.as_mut_ptr().add(1);
            assert_eq!(
                WSADuplicateSocketA(s, 0, std::ptr::null_mut()),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(WSADuplicateSocketA(s, u32::MAX, info), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(
                WSADuplicateSocketA(s, pid, std::ptr::null_mut()),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(WSADuplicateSocketA(s, pid, info), 0);
            assert_eq!((raw[0], raw[373]), (0xa5, 0xa5));
            assert_eq!(setsockopt(s, 0xffff, EXCLUSIVE, &1u8, 1), 0);
            let alias = WSASocketA(-1, -1, -1, info.cast(), 0, WSA_FLAG_NO_HANDLE_INHERIT);
            assert_ne!(alias, INVALID_SOCKET);
            assert_eq!(WSASocketA(-1, -1, -1, info.cast(), 0, 0), INVALID_SOCKET);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(snapshot_guest_sockets().unwrap().len(), before + 1);
            read_flag(alias, EXCLUSIVE, 1);
            assert_eq!(setsockopt(alias, 0xffff, EXCLUSIVE, &0u8, 1), 0);
            read_flag(s, EXCLUSIVE, 0);
            assert_eq!(closesocket(s), 0);
            assert_eq!(setsockopt(alias, 0xffff, REUSE, &1u8, 1), 0);
            assert_eq!(WSADuplicateSocketA(alias, pid, info), 0);
            assert_eq!(closesocket(alias), 0);
            // A pending duplication record retains the underlying socket.
            let last = WSASocketA(0, 0, 0, info.cast(), 0, 0);
            assert_ne!(last, INVALID_SOCKET);
            read_flag(last, REUSE, 1);
            assert_eq!(closesocket(last), 0);
            assert_eq!(snapshot_guest_sockets().unwrap().len(), before);
        }
    }
}
