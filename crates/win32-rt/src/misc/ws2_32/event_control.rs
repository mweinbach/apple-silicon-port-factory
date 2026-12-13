//! Shared nonblocking mode and event selection. Wine 12.0-rc2
//! server/sock.c and dlls/ws2_32/{socket,tests/sock}.c. Copyright (C)
//! 1993-1997 John Brezak, Erik Bos, Alex Korobka, 1999 Marcus Meissner,
//! Ove Kåven, 2001 Stefan Leichter, 2002 Martin Wilck, 2004 Hans Leidekker,
//! 2005 Thomas Kho, 2006-2008 Kai Blin, 2008 Jeff Zaroyko and 2017 Dmitry
//! Timoshkov. LGPL-2.1-or-later.
//!
//! Microsoft Learn WSADuplicateSocket documents one event registration
//! and one nonblocking mode across all aliases of a socket.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize};

#[derive(Default)]
pub(super) struct Selection {
    // The native fd always has O_NONBLOCK. Only this guest-visible flag
    // decides whether a synchronous operation should wait for readiness.
    nonblocking: AtomicBool,
    // Protected by EVENT_SELECT.inner. Zero means no registered listener.
    owner: AtomicUsize,
    // A notification may precede the guest's WSAEventSelect call.
    network_ready: AtomicUsize,
}

impl Selection {
    pub(super) fn accepted(parent: &SocketMeta) -> Self {
        Self {
            nonblocking: AtomicBool::new(parent.nonblocking()),
            owner: AtomicUsize::new(0),
            network_ready: AtomicUsize::new(0),
        }
    }

    pub(super) fn network_changed(&self, bit: usize) {
        self.network_ready.fetch_or(1 << bit, Ordering::Release);
        self.deliver_network_changes();
    }

    fn deliver_network_changes(&self) {
        if self.network_ready.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut messages = Vec::new();
        let event = {
            let mut st = EVENT_SELECT.inner.lock().unwrap();
            let owner = self.owner.load(Ordering::Relaxed);
            let Some(entry) = st.entries.get_mut(&owner) else {
                return;
            };
            let selected = entry.mask as usize;
            let pending = self.network_ready.fetch_and(!selected, Ordering::AcqRel) & selected;
            let mut signal = false;
            for bit in [address_change::ROUTING_BIT, address_change::EVENT_BIT] {
                if pending & (1 << bit) != 0 {
                    signal |= entry.record(bit, 0);
                }
            }
            if !signal {
                return;
            }
            entry.drain_async_select_messages(owner, &mut messages);
            entry.event
        };
        if event != 0 {
            unsafe {
                crate::kernel32::threads::SetEvent(event as HANDLE);
            }
        }
        for (hwnd, msg, socket, param) in messages {
            post::send(hwnd, 0, msg, socket, param);
        }
    }
}

impl SocketMeta {
    pub(super) fn nonblocking(&self) -> bool {
        self.selection.nonblocking.load(Ordering::Acquire)
    }

    pub(super) fn set_nonblocking(&self, s: usize, enabled: bool) -> Result<(), u32> {
        let _guard = EVENT_SELECT.inner.lock().unwrap();
        if lookup_fd(s) != Some(self.fd) {
            return Err(WSAENOTSOCK);
        }
        let state = &self.selection;
        if !enabled && state.owner.load(Ordering::Relaxed) != 0 {
            return Err(WSAEINVAL);
        }
        state.nonblocking.store(enabled, Ordering::Release);
        Ok(())
    }
}

impl EventSelectInner {
    // Keep the common single-descriptor and no-registration paths free
    // of extra socket table lookups. Keys are never raw host descriptors.
    pub(super) fn owner(&self, s: usize) -> usize {
        if self.entries.is_empty() || self.entries.contains_key(&s) {
            return s;
        }
        lookup_meta(s)
            .map(|m| m.selection.owner.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    fn set_owner(&mut self, meta: &SocketMeta, owner: usize) {
        let state = &meta.selection;
        let prior = state.owner.swap(owner, Ordering::Relaxed);
        if prior != 0 {
            self.entries.remove(&prior);
        }
        // Cancelling event selection leaves the socket in nonblocking
        // mode until an explicit FIONBIO request restores blocking mode.
        state.nonblocking.store(true, Ordering::Release);
    }

    pub(super) fn release(&mut self, s: usize, meta: &SocketMeta) -> bool {
        let Some(mut entry) = self.entries.remove(&s) else {
            return false;
        };
        // The poller must stop referencing the descriptor being closed.
        // Retain the registration on a live alias of this same endpoint.
        let sockets = SOCKETS.lock().unwrap();
        let next = sockets
            .iter()
            .filter(|(_, candidate)| Arc::ptr_eq(&candidate.selection, &meta.selection))
            .min_by_key(|(key, _)| **key);
        let owner = if let Some((&key, candidate)) = next {
            entry.fd = candidate.fd;
            self.entries.insert(key, entry);
            key
        } else {
            0
        };
        meta.selection.owner.store(owner, Ordering::Relaxed);
        true
    }

    pub(super) fn inherit(&mut self, parent: usize, child: usize, child_fd: i32) {
        let Some(entry) = self.entries.get(&self.owner(parent)) else {
            return;
        };
        let (event, hwnd, wmsg, mask) = (entry.event, entry.hwnd, entry.wmsg, entry.mask);
        if let Some(meta) = lookup_meta(child).filter(|m| m.fd == child_fd) {
            self.insert(child, &meta, event, hwnd, wmsg, mask);
            wake_fd_write(self.wake_w);
        }
    }

    fn insert(
        &mut self,
        s: usize,
        meta: &SocketMeta,
        event: usize,
        hwnd: usize,
        wmsg: u32,
        mask: i32,
    ) {
        self.set_owner(meta, if mask == 0 { 0 } else { s });
        if mask == 0 {
            return;
        }
        let is_stream = meta.sock_type == libc::SOCK_STREAM;
        let connected = meta.connected();
        self.entries.insert(
            s,
            EventSelectEntry {
                fd: meta.fd,
                is_stream,
                event,
                hwnd,
                wmsg,
                mask,
                listening: meta.listening(),
                connecting: meta.connecting,
                connected,
                read_fired: false,
                write_armed: mask & FD_WRITE != 0 && (!is_stream || connected),
                oob_fired: false,
                accept_fired: false,
                close_fired: false,
                pending_events: 0,
                pending_errors: [0; FD_MAX_EVENTS],
            },
        );
    }
}

pub(super) fn select(s: usize, event: usize, hwnd: usize, wmsg: u32, mask: i32) -> i32 {
    let mut st = EVENT_SELECT.inner.lock().unwrap();
    let Some(meta) = lookup_meta(s) else {
        return err(WSAENOTSOCK, SOCKET_ERROR);
    };
    if mask != 0 {
        if let Err(code) = ensure_event_poller_started(&mut st) {
            return err(code, SOCKET_ERROR);
        }
    }
    st.insert(s, &meta, event, hwnd, wmsg, mask);
    wake_fd_write(st.wake_w);
    drop(st);
    meta.selection.deliver_network_changes();
    err(0, 0)
}

pub(super) unsafe fn bytes_available(meta: &SocketMeta) -> Result<u32, u32> {
    if meta.sock_type == libc::SOCK_DGRAM {
        // In XNU bsd/kern/sys_socket.c, FIONREAD counts ancillary data
        // and source addresses. soo_stat subtracts sb_ctl, yielding the
        // total queued datagram payload size documented by Winsock.
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if libc::fstat(meta.fd, stat.as_mut_ptr()) != 0 {
            return Err(last_errno_wsa());
        }
        return u32::try_from(stat.assume_init().st_size).map_err(|_| WSAEMSGSIZE);
    }
    let mut value = 0u32;
    if libc::ioctl(meta.fd, libc::FIONREAD, &mut value) != 0 {
        return Err(last_errno_wsa());
    }
    Ok(value)
}

pub(super) unsafe fn at_mark(meta: &SocketMeta) -> Result<u32, u32> {
    if meta.sock_type == libc::SOCK_STREAM && meta.connected() {
        // A connected Windows stream reports TRUE when no urgent data
        // remains. Darwin SIOCATMARK alone only tests SS_RCVATMARK.
        let mut pfd = libc::pollfd {
            fd: meta.fd,
            events: libc::POLLPRI,
            revents: 0,
        };
        if libc::poll(&mut pfd, 1, 0) == -1 {
            return Err(last_errno_wsa());
        }
        if pfd.revents & libc::POLLNVAL != 0 {
            return Err(WSAENOTSOCK);
        }
        return Ok(u32::from(pfd.revents & libc::POLLPRI == 0));
    }
    let mut value = 0i32;
    if libc::ioctl(meta.fd, libc::SIOCATMARK, &mut value) != 0 {
        return Err(last_errno_wsa());
    }
    Ok(u32::from(value != 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    const FIONBIO: u32 = 0x8004_667e;
    const FIONREAD: u32 = 0x4004_667f;
    const SIOCATMARK: u32 = 0x4004_7307;

    #[test]
    fn nonblocking_mode_and_event_selection_follow_duplicate_handles() {
        unsafe {
            let socket = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            assert_ne!(socket, INVALID_SOCKET);
            let event = WSACreateEvent();
            assert!(!event.is_null());
            let mut ticket = [0u8; 372];
            assert_eq!(
                WSADuplicateSocketA(socket, std::process::id(), ticket.as_mut_ptr()),
                0
            );
            let copy = WSASocketA(-1, -1, -1, ticket.as_ptr().cast(), 0, 1);
            assert_ne!(copy, INVALID_SOCKET);

            let mut mode = 1;
            assert_eq!(ioctlsocket(copy, FIONBIO as i32, &mut mode), 0);
            assert!(is_guest_nonblocking(socket));
            mode = 0;
            assert_eq!(ioctlsocket(socket, FIONBIO as i32, &mut mode), 0);
            assert!(!is_guest_nonblocking(copy));
            assert_eq!(
                WSAEventSelect(copy, 1usize as HANDLE, FD_ACCEPT),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert!(!is_guest_nonblocking(socket));

            // No bind or listen. Feed the event recorder directly.
            assert_eq!(WSAEventSelect(socket, event, FD_ACCEPT), 0);
            assert!(is_guest_nonblocking(copy));
            assert_eq!(ioctlsocket(copy, FIONBIO as i32, &mut mode), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(WSAEventSelect(copy, null_mut(), 0), 0);
            assert!(is_guest_nonblocking(socket));
            assert_eq!(ioctlsocket(socket, FIONBIO as i32, &mut mode), 0);

            assert_eq!(WSAEventSelect(socket, event, FD_ACCEPT), 0);
            assert_eq!(WSAEventSelect(copy, event, FD_ACCEPT), 0);
            {
                let mut st = EVENT_SELECT.inner.lock().unwrap();
                assert!(!st.entries.contains_key(&socket));
                assert_eq!(st.owner(socket), copy);
                assert!(st
                    .entries
                    .get_mut(&copy)
                    .unwrap()
                    .record(FD_ACCEPT_BIT, WSAECONNABORTED as i32));
            }
            let mut bytes = [0xa5u8; std::mem::size_of::<WsaNetworkEvents>() + 2];
            let events = bytes.as_mut_ptr().add(1).cast::<WsaNetworkEvents>();
            assert_eq!(
                WSAEnumNetworkEvents(socket, event, 1usize as *mut _),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(WSAEnumNetworkEvents(socket, event, events), 0);
            let result = events.read_unaligned();
            assert_eq!(result.l_network_events, FD_ACCEPT);
            assert_eq!(result.i_error_code[FD_ACCEPT_BIT], WSAECONNABORTED as i32);
            assert_eq!(WSAEnumNetworkEvents(copy, null_mut(), events), 0);
            assert_eq!(events.read_unaligned().l_network_events, 0);
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xa5, 0xa5));

            assert_eq!(closesocket(copy), 0);
            // Replacing the native endpoint preserves the descriptor's
            // registration and FIONBIO interlock.
            assert_eq!(reuse_socket_fd(socket), Ok(()));
            assert!(is_guest_nonblocking(socket));
            assert_eq!(EVENT_SELECT.inner.lock().unwrap().owner(socket), socket);
            assert_eq!(ioctlsocket(socket, FIONBIO as i32, &mut mode), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(WSAEventSelect(socket, null_mut(), 0), 0);
            assert_eq!(ioctlsocket(socket, FIONBIO as i32, &mut mode), 0);
            assert!(!is_guest_nonblocking(socket));
            assert_eq!(closesocket(socket), 0);
            assert_eq!(WSACloseEvent(event), TRUE);
        }
    }

    #[test]
    fn ioctl_counts_preserve_short_outputs_and_ignore_unused_buffer_direction() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            assert_ne!(s, INVALID_SOCKET);
            let mut value = [0xa5u8; 6];
            let ptr = value.as_mut_ptr().add(1).cast::<u32>();
            let mut ov: OVERLAPPED = std::mem::zeroed();
            for code in [FIONREAD, SIOCATMARK, FIONBIO] {
                assert_eq!(
                    ioctlsocket(s, code as i32, 1usize as *mut u32),
                    SOCKET_ERROR
                );
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!(
                    WSAIoctl(
                        s,
                        code,
                        ptr.cast(),
                        4,
                        ptr.cast(),
                        4,
                        null_mut(),
                        null_mut(),
                        null_mut()
                    ),
                    SOCKET_ERROR
                );
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            }
            for code in [FIONREAD, SIOCATMARK] {
                let mut n = u32::MAX;
                ptr.write_unaligned(u32::MAX);
                assert_eq!(
                    WSAIoctl(
                        s,
                        code,
                        null_mut(),
                        0,
                        ptr.cast(),
                        3,
                        &mut n,
                        null_mut(),
                        null_mut()
                    ),
                    SOCKET_ERROR
                );
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                assert_eq!((n, ptr.read_unaligned()), (u32::MAX, u32::MAX));
                store_ov_internal_high(&mut ov, 99);
                assert_eq!(
                    WSAIoctl(
                        s,
                        code,
                        1usize as *mut _,
                        4,
                        ptr.cast(),
                        4,
                        &mut n,
                        (&mut ov as *mut OVERLAPPED).cast(),
                        null_mut()
                    ),
                    0
                );
                assert_eq!((n, ptr.read_unaligned(), WSAGetLastError()), (4, 0, 0));
                assert_eq!(load_ov_internal(&mut ov), STATUS_SUCCESS);
                assert_eq!(load_ov_internal_high(&mut ov), 0);
            }
            let mut n = u32::MAX;
            ptr.write_unaligned(1);
            assert_eq!(
                WSAIoctl(
                    s,
                    FIONBIO,
                    ptr.cast(),
                    5,
                    1usize as *mut _,
                    4,
                    &mut n,
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!((n, WSAGetLastError()), (0, 0));
            assert!(is_guest_nonblocking(s));
            assert_eq!((value[0], value[5]), (0xa5, 0xa5));
            assert_eq!(closesocket(s), 0);

            let udp = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_eq!(ioctlsocket(udp, FIONREAD as i32, ptr), 0);
            assert_eq!(ptr.read_unaligned(), 0);
            assert_eq!(closesocket(udp), 0);
        }
    }
}
