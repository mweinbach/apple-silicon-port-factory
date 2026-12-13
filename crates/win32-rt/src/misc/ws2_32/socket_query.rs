//! WSAIoctl queries for the base socket and the TCP send window. ABI and
//! completion results follow Wine 12.0-rc2 include/{mswsock,ws2ipdef}.h
//! and dlls/ws2_32/{socket,tests/sock}.c. Copyright (C) the Wine project,
//! 1993-1997 John Brezak, Erik Bos, Alex Korobka, 2001 Stefan Leichter,
//! 2002 Martin Wilck, 2004 Hans Leidekker, 2005 Thomas Kho, Marcus
//! Meissner, 2006-2008 Kai Blin, 2008 Jeff Zaroyko and 2017 Dmitry
//! Timoshkov. LGPL-2.1-or-later.

use super::*;
use crate::misc::mswsock::storage::writable;
use std::mem::{offset_of, size_of};

pub(super) const INTERFACE_LIST: u32 = 0x4004_747f;
pub(super) const BASE_HANDLE: u32 = 0x4800_0022;
pub(super) const IDEAL_SEND_BACKLOG: u32 = 0x4004_747b;
const STATUS_NOT_SUPPORTED: usize = 0xc000_00bb;

// Exposed providers are base providers. Their base handle is the same
// guest-side SOCKET, never the Darwin fd or an internal object address.
pub(super) unsafe fn base_handle(
    s: usize,
    out: *mut c_void,
    capacity: u32,
    bytes: *mut u32,
    ov: *mut c_void,
    completion: *mut c_void,
) -> i32 {
    if let Err(code) = writable(bytes, 1) {
        return err(code, SOCKET_ERROR);
    }
    if !ov.is_null() {
        // Wine tests/sock.c:test_base_handle observes ERROR_IO_PENDING
        // followed by an unsupported completion, with no immediate writes
        // to the handle or byte-count outputs.
        if let Err(code) = writable(ov.cast::<OVERLAPPED>(), 1) {
            return err(code, SOCKET_ERROR);
        }
        let thread = (!completion.is_null()).then(crate::thread::ensure_current_thread_object);
        let binding = lookup_io_completion_binding(s as HANDLE);
        finish_overlapped_op(
            s,
            ov as usize,
            completion as usize,
            binding.as_deref(),
            thread.as_ref(),
            crate::teb::thread_id(),
            STATUS_NOT_SUPPORTED,
            0,
            0,
            false,
        );
        return err(WSA_IO_PENDING, SOCKET_ERROR);
    }
    if capacity < size_of::<usize>() as u32 || writable(out.cast::<usize>(), 1).is_err() {
        return err(WSAEFAULT, SOCKET_ERROR);
    }
    out.cast::<usize>().write_unaligned(s);
    bytes.write_unaligned(size_of::<usize>() as u32);
    err(0, 0)
}

// Wine 12.0-rc2 tests/sock.c:test_get_interface_list distinguishes
// the immediate byte count, the IOCP status and the Winsock APC error.
pub(super) unsafe fn interface_list(
    s: usize,
    out: *mut c_void,
    capacity: u32,
    bytes: *mut u32,
    ov: *mut c_void,
    completion: *mut c_void,
) -> i32 {
    if let Err(code) = writable(bytes, 1) {
        return err(code, SOCKET_ERROR);
    }
    if !ov.is_null() && writable(ov.cast::<OVERLAPPED>(), 1).is_err() {
        return err(WSAEFAULT, SOCKET_ERROR);
    }
    let (status, transferred) = match wsa_ioctl_get_interface_list(out, capacity) {
        Ok(Some(n)) => (STATUS_SUCCESS, n),
        Ok(None) => (0xc000_0023, 0), // STATUS_BUFFER_TOO_SMALL
        Err(code) => return err(code, SOCKET_ERROR),
    };
    if ov.is_null() {
        bytes.write_unaligned(transferred);
        return if status == STATUS_SUCCESS {
            err(0, 0)
        } else {
            err(WSAEFAULT, SOCKET_ERROR)
        };
    }
    let thread = (!completion.is_null()).then(crate::thread::ensure_current_thread_object);
    let binding = lookup_io_completion_binding(s as HANDLE);
    finish_overlapped_op(
        s,
        ov as usize,
        completion as usize,
        binding.as_deref(),
        thread.as_ref(),
        crate::teb::thread_id(),
        status,
        transferred as usize,
        0,
        false,
    );
    err(WSA_IO_PENDING, SOCKET_ERROR)
}

// RFC 5681 section 2 and XNU bsd/netinet/tcp_output.c limit outstanding
// data to the smaller of the congestion and advertised receive windows.
// Both Darwin TCP_CONNECTION_INFO fields are bytes. Microsoft Learn caps
// SIO_IDEAL_SEND_BACKLOG_QUERY at 16 MiB. Preserve the live window even
// when it falls below the loopback value observed by Wine.
fn send_window(cwnd: u32, advertised: u32) -> u32 {
    cwnd.min(advertised).min(16 * 1024 * 1024)
}

pub(super) unsafe fn backlog(s: usize, out: *mut c_void, capacity: u32) -> Result<(), u32> {
    if capacity < 4 {
        return Err(WSAEINVAL);
    }
    writable(out.cast::<u32>(), 1)?;
    let sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    if meta.sock_type != libc::SOCK_STREAM || !matches!(meta.protocol, 0 | libc::IPPROTO_TCP) {
        return Err(WSAEOPNOTSUPP);
    }
    // A nonblocking connect may have completed before FD_CONNECT was
    // observed. Query the peer directly without consuming SO_ERROR.
    let mut peer: libc::sockaddr_storage = std::mem::zeroed();
    let mut len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    if libc::getpeername(meta.fd, std::ptr::from_mut(&mut peer).cast(), &mut len) != 0 {
        return Err(last_errno_wsa());
    }
    let mut info: libc::tcp_connection_info = std::mem::zeroed();
    len = size_of::<libc::tcp_connection_info>() as libc::socklen_t;
    if libc::getsockopt(
        meta.fd,
        libc::IPPROTO_TCP,
        libc::TCP_CONNECTION_INFO,
        std::ptr::from_mut(&mut info).cast(),
        &mut len,
    ) != 0
    {
        return Err(last_errno_wsa());
    }
    if (len as usize) < offset_of!(libc::tcp_connection_info, tcpi_snd_wnd) + size_of::<u32>() {
        return Err(WSAEOPNOTSUPP);
    }
    out.cast::<u32>()
        .write_unaligned(send_window(info.tcpi_snd_cwnd, info.tcpi_snd_wnd));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{CreateIoCompletionPort, GetQueuedCompletionStatus};
    use crate::kernel32::threads::CloseHandle;
    use std::ptr::null_mut;

    #[test]
    fn interface_records_use_compact_masks_and_async_completion_lengths() {
        unsafe {
            let mask = [6u8, 0, 0, 0, 255, 255, 42, 43];
            let mut output = [0xa5; 24];
            write_sockaddr_gen(&mut output, mask.as_ptr().cast());
            assert_eq!(output[..2], AF_INET.to_ne_bytes());
            assert_eq!(output[2..8], [0, 0, 255, 255, 0, 0]);
            assert!(output[8..].iter().all(|&b| b == 0));

            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let port = CreateIoCompletionPort(s as HANDLE, null_mut(), 0x1234, 0);
            assert!(!port.is_null());
            let mut bytes = vec![0xa5u8; 76 * 256 + 2];
            let out = bytes.as_mut_ptr().add(1);
            let capacity = bytes.len() as u32 - 2;
            let query = |capacity, count, ov| {
                WSAIoctl(
                    s,
                    INTERFACE_LIST,
                    null_mut(),
                    0,
                    out.cast(),
                    capacity,
                    count,
                    ov,
                    null_mut(),
                )
            };
            let mut count = u32::MAX;
            assert_eq!(query(capacity, null_mut(), null_mut()), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(query(75, &mut count, null_mut()), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(count, 0);
            assert!(bytes.iter().all(|&v| v == 0xa5));
            assert_eq!(query(capacity, &mut count, null_mut()), 0);
            assert_eq!(WSAGetLastError(), 0);
            assert!(count > 0 && count % 76 == 0);
            let mut loopback = false;
            for i in 0..count as usize / 76 {
                let row = out.cast::<WinInterfaceInfo>().add(i).read_unaligned();
                assert_eq!(row.address[..2], AF_INET.to_ne_bytes());
                assert_eq!(row.netmask[..2], AF_INET.to_ne_bytes());
                if row.flags & 4 != 0 {
                    loopback = true;
                }
                if row.flags & 2 != 0 {
                    for byte in 4..8 {
                        assert_eq!(row.broadcast[byte], row.address[byte] | !row.netmask[byte]);
                    }
                } else {
                    assert_eq!(row.broadcast, [0; 24]);
                }
            }
            assert!(loopback);
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xa5, 0xa5));

            for (len, status, ok) in [(75, 0xc000_0023, FALSE), (capacity, STATUS_SUCCESS, TRUE)] {
                let mut ov: OVERLAPPED = std::mem::zeroed();
                let p = std::ptr::from_mut(&mut ov);
                count = 0xdead_beef;
                assert_eq!(query(len, &mut count, p.cast()), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
                assert_eq!(count, 0xdead_beef);
                let mut key = 0;
                let mut packet = null_mut();
                assert_eq!(
                    GetQueuedCompletionStatus(port, &mut count, &mut key, &mut packet, 100),
                    ok
                );
                if ok == FALSE {
                    assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                    assert_eq!(ntstatus_to_wsa(status), WSAEFAULT);
                    assert_eq!(count, 0);
                } else {
                    assert!(count > 0 && count % 76 == 0);
                }
                assert_eq!((key, packet), (0x1234, p));
                assert_eq!(load_ov_internal(p), status);
                assert_eq!(load_ov_internal_high(p), count as usize);
            }
            assert_eq!(CloseHandle(port), TRUE);
            assert_eq!(closesocket(s), 0);
        }
    }

    #[test]
    fn send_backlog_checks_transport_and_uses_native_byte_windows() {
        assert_eq!(send_window(14480, 65535), 14480);
        assert_eq!(send_window(1_000_000, 0), 0);
        assert_eq!(send_window(2_000_000, 800_000), 800_000);
        assert_eq!(send_window(u32::MAX, u32::MAX), 16 * 1024 * 1024);
        unsafe {
            for (ty, code) in [
                (libc::SOCK_STREAM, WSAENOTCONN),
                (libc::SOCK_DGRAM, WSAEOPNOTSUPP),
            ] {
                let s = socket(AF_INET.into(), ty, 0);
                assert_ne!(s, INVALID_SOCKET);
                let mut out = [0xa5u8; 6];
                let p = out.as_mut_ptr().add(1).cast();
                for (len, expected) in [(3, WSAEINVAL), (4, code)] {
                    let mut n = u32::MAX;
                    assert_eq!(
                        WSAIoctl(
                            s,
                            IDEAL_SEND_BACKLOG,
                            null_mut(),
                            0,
                            p,
                            len,
                            &mut n,
                            null_mut(),
                            null_mut()
                        ),
                        SOCKET_ERROR
                    );
                    assert_eq!((n, WSAGetLastError()), (0, expected as i32));
                    assert_eq!(out, [0xa5; 6]);
                }
                assert_eq!(closesocket(s), 0);
            }
        }
    }

    #[test]
    fn base_handle_is_guest_sized_and_async_error_reaches_iocp() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_ne!(s, INVALID_SOCKET);
            let mut storage = [0xa5u8; 14];
            let handle = storage.as_mut_ptr().add(1).cast::<usize>();
            let bytes = storage.as_mut_ptr().add(9).cast::<u32>();
            let query = |len, n, ov| {
                WSAIoctl(
                    s,
                    BASE_HANDLE,
                    null_mut(),
                    0,
                    handle.cast(),
                    len,
                    n,
                    ov,
                    null_mut(),
                )
            };
            assert_eq!(query(8, null_mut(), null_mut()), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(query(7, bytes, null_mut()), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(storage, [0xa5; 14]);
            assert_eq!(query(8, bytes, null_mut()), 0);
            assert_eq!(
                (
                    handle.read_unaligned(),
                    bytes.read_unaligned(),
                    WSAGetLastError()
                ),
                (s, 8, 0)
            );
            assert_eq!((storage[0], storage[13]), (0xa5, 0xa5));

            let port = CreateIoCompletionPort(s as HANDLE, null_mut(), 0x1234, 0);
            assert!(!port.is_null());
            let mut ov: OVERLAPPED = std::mem::zeroed();
            storage.fill(0xa5);
            assert_eq!(
                query(8, bytes, std::ptr::from_mut(&mut ov).cast()),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(storage, [0xa5; 14]);
            let mut count = u32::MAX;
            let mut key = 0;
            let mut packet = null_mut();
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut count, &mut key, &mut packet, 100),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                (count, key, packet),
                (0, 0x1234, std::ptr::from_mut(&mut ov))
            );
            assert_eq!(load_ov_internal(&mut ov), STATUS_NOT_SUPPORTED);
            assert_eq!(load_ov_internal_high(&mut ov), 0);
            assert_eq!(ntstatus_to_wsa(STATUS_NOT_SUPPORTED), WSAEOPNOTSUPP);
            assert_eq!(CloseHandle(port), TRUE);
            assert_eq!(closesocket(s), 0);
        }
    }

    #[test]
    fn base_handle_async_denial_uses_winsock_error_for_apc() {
        use std::sync::atomic::AtomicUsize;
        static RESULT: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn done(code: u32, n: u32, ov: usize, flags: u32) {
            RESULT.store(
                if (code, n, flags) == (WSAEOPNOTSUPP, 0, 0) {
                    ov
                } else {
                    usize::MAX
                },
                Ordering::Release,
            );
        }
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let mut handle = usize::MAX;
            let mut n = u32::MAX;
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let p = std::ptr::from_mut(&mut ov);
            RESULT.store(0, Ordering::Release);
            assert_eq!(
                WSAIoctl(
                    s,
                    BASE_HANDLE,
                    null_mut(),
                    0,
                    std::ptr::from_mut(&mut handle).cast(),
                    8,
                    &mut n,
                    p.cast(),
                    done as *const () as *mut c_void
                ),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(RESULT.load(Ordering::Acquire), 0);
            assert_eq!(
                crate::kernel32::time::SleepEx(200, TRUE),
                WAIT_IO_COMPLETION
            );
            assert_eq!(RESULT.load(Ordering::Acquire), p as usize);
            assert_eq!((handle, n), (usize::MAX, u32::MAX));
            assert_eq!(closesocket(s), 0);
        }
    }
}
