//! WSAIoctl UDP receive error controls. The two control numbers and
//! BOOL input layout follow Wine 12.0-rc2 include/mswsock.h and
//! dlls/ws2_32/tests/sock.c. Semantics follow Microsoft Learn's Winsock
//! IOCTLs and recvfrom documentation. Darwin's ICMP-to-errno translation
//! is defined in XNU bsd/netinet/ip_input.c and netinet6/ip6_input.c.
//! Wine copyright (C) the Wine project, 2002 Martin Wilck, 2005 Thomas
//! Kho, 2008 Jeff Zaroyko and 2017 Dmitry Timoshkov. LGPL-2.1-or-later.

use super::*;
use std::sync::atomic::AtomicU8;

pub(super) const CONNRESET: u32 = 0x9800_000c;
pub(super) const NETRESET: u32 = 0x9800_000f;

const PORT: u8 = 1;
const NETWORK: u8 = 2;

/// Both conditions are reported by default. WSADuplicateSocket aliases
/// share this policy. It never changes stream errors or send failures.
#[derive(Default)]
pub(super) struct Policy {
    suppressed: AtomicU8,
}

fn is_udp(meta: &SocketMeta) -> bool {
    meta.sock_type == libc::SOCK_DGRAM && matches!(meta.protocol, 0 | libc::IPPROTO_UDP)
}

pub(super) unsafe fn configure(
    meta: &SocketMeta,
    code: u32,
    input: *const c_void,
    size: u32,
) -> Result<(), u32> {
    if !is_udp(meta) {
        return Err(WSAEOPNOTSUPP);
    }
    if size < 4 {
        return Err(WSAEFAULT);
    }
    let enabled = crate::misc::mswsock::storage::read(input.cast::<i32>())? != 0;
    let bit = match code {
        CONNRESET => PORT,
        NETRESET => NETWORK,
        _ => return Err(WSAEOPNOTSUPP),
    };
    let policy = &meta.shared.udp.suppressed;
    if enabled {
        policy.fetch_and(!bit, Ordering::AcqRel);
    } else {
        policy.fetch_or(bit, Ordering::AcqRel);
    }
    Ok(())
}

/// Return None to consume a disabled datagram notification and retry the
/// receive. The original deadline and nonblocking semantics are retained.
/// XNU exposes the pending socket error rather than the ICMP packet type,
/// so it cannot distinguish IPv4 TTL expiry from other EHOSTUNREACH reports.
/// Leave EHOSTUNREACH intact even when network notifications are suppressed.
pub(super) fn receive_error(s: usize, error: i32) -> Option<i32> {
    let (bit, mapped) = match error {
        libc::ECONNREFUSED | libc::ECONNRESET => (PORT, libc::ECONNRESET),
        libc::ENETUNREACH | libc::ENETRESET => (NETWORK, libc::ENETRESET),
        _ => return Some(error),
    };
    let sockets = SOCKETS.lock().unwrap();
    let Some(meta) = sockets.get(&s).filter(|meta| is_udp(meta)) else {
        return Some(error);
    };
    (meta.shared.udp.suppressed.load(Ordering::Acquire) & bit == 0).then_some(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn udp_reports_are_independent_and_inherited_by_duplicate_handles() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            let stream = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            assert_ne!(s, INVALID_SOCKET);
            assert_ne!(stream, INVALID_SOCKET);
            let mut info = [0u8; 372];
            assert_eq!(
                WSADuplicateSocketA(s, std::process::id(), info.as_mut_ptr()),
                0
            );
            let copy = WSASocketA(-1, -1, -1, info.as_ptr().cast(), 0, 0);
            assert_ne!(copy, INVALID_SOCKET);
            let mut option = [0xa5u8; 6];
            let input = option.as_mut_ptr().add(1).cast::<i32>();
            let mut transferred = u32::MAX;
            let set = |socket, code, value, n, transferred: *mut u32| {
                input.write_unaligned(value);
                WSAIoctl(
                    socket,
                    code,
                    input.cast(),
                    n,
                    null_mut(),
                    0,
                    transferred,
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(set(stream, CONNRESET, 0, 4, &mut transferred), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP as i32);
            assert_eq!(set(s, CONNRESET, 0, 3, &mut transferred), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(receive_error(s, libc::ECONNREFUSED), Some(libc::ECONNRESET));
            assert_eq!(
                receive_error(s, libc::EHOSTUNREACH),
                Some(libc::EHOSTUNREACH)
            );
            assert_eq!(set(s, CONNRESET, 0, 4, &mut transferred), 0);
            assert_eq!((transferred, WSAGetLastError()), (0, 0));
            assert_eq!(receive_error(copy, libc::ECONNREFUSED), None);
            assert_eq!(
                receive_error(copy, libc::ENETUNREACH),
                Some(libc::ENETRESET)
            );
            assert_eq!(set(copy, NETRESET, 0, 4, &mut transferred), 0);
            assert_eq!(receive_error(s, libc::ENETUNREACH), None);
            assert_eq!(
                receive_error(s, libc::EHOSTUNREACH),
                Some(libc::EHOSTUNREACH)
            );
            assert_eq!(receive_error(s, libc::EAGAIN), Some(libc::EAGAIN));
            assert_eq!(receive_error(s, libc::ECONNRESET), None);
            assert_eq!(
                receive_error(stream, libc::ECONNREFUSED),
                Some(libc::ECONNREFUSED)
            );
            assert_eq!(set(s, CONNRESET, 1, 4, &mut transferred), 0);
            assert_eq!(
                receive_error(copy, libc::ECONNREFUSED),
                Some(libc::ECONNRESET)
            );
            assert_eq!(receive_error(copy, libc::ENETRESET), None);
            assert_eq!(closesocket(s), 0);
            assert_eq!(set(copy, NETRESET, -1, 4, &mut transferred), 0);
            assert_eq!(receive_error(copy, libc::ENETRESET), Some(libc::ENETRESET));
            assert_eq!(errno_to_wsa(libc::ENETRESET), WSAENETRESET);
            assert_eq!(
                ntstatus_to_wsa(receive_status(libc::ENETRESET)),
                WSAENETRESET
            );
            assert_eq!(
                ntstatus_to_wsa(receive_status(libc::ECONNRESET)),
                WSAECONNRESET
            );
            assert_eq!((option[0], option[5]), (0xa5, 0xa5));
            assert_eq!(closesocket(copy), 0);
            assert_eq!(closesocket(stream), 0);
        }
    }
}
