//! Conditional acceptance and deferred ownership. Wine 12.0-rc2
//! dlls/ws2_32/{socket.c,tests/sock.c}, server/sock.c, winsock2.h.
//! Copyright (C) 1993-1997 John Brezak, Erik Bos, Alex Korobka,
//! 1999 Marcus Meissner, Ove Kåven, 2001 Stefan Leichter, 2002 Martin
//! Wilck, 2004 Hans Leidekker, 2005 Thomas Kho, 2006-2008 Kai Blin.
//! LGPL-2.1-or-later.
//!
//! The provider owns the accepted descriptor until the decision. There
//! is no guest handle, event registration or IP Helper row to leak on a
//! rejection, and no callback executes while holding a socket lock.
use super::*;
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd};

struct Request {
    fd: OwnedFd,
    peer: libc::sockaddr_storage,
    len: libc::socklen_t,
}

#[derive(Default)]
pub(super) struct Deferred(Mutex<VecDeque<Request>>);

pub(super) enum Attempt {
    // Wine test_accept retries immediately. Its AcceptEx test instead
    // waits for the next listener readiness and takes the deferred peer.
    Synchronous,
    SubmitAcceptEx,
    PollAcceptEx,
}

impl Deferred {
    // All aliases of a listening socket refer to this one queue. A callback
    // may reenter WSAAccept, so never overwrite another deferred descriptor.
    fn put(&self, request: Request) -> Result<(), u32> {
        let mut queue = self.0.lock().unwrap();
        queue.try_reserve(1).map_err(|_| WSAENOBUFS)?;
        queue.push_front(request);
        Ok(())
    }

    pub(super) fn take(
        &self,
        attempt: Attempt,
        peer: &mut libc::sockaddr_storage,
        len: &mut libc::socklen_t,
    ) -> Result<Option<OwnedFd>, i32> {
        let mut queue = self.0.lock().unwrap();
        if !queue.is_empty() && matches!(attempt, Attempt::SubmitAcceptEx) {
            return Err(libc::EWOULDBLOCK);
        }
        Ok(queue.pop_front().map(|request| {
            *peer = request.peer;
            *len = request.len;
            request.fd
        }))
    }
}

// WSABUF, with the four padding bytes explicitly initialized before
// exposing the record to an x86-64 callback.
#[repr(C)]
#[derive(Default)]
struct Buffer {
    len: u32,
    reserved: u32,
    buf: *mut u8,
}

const _: () = {
    assert!(std::mem::size_of::<Buffer>() == std::mem::size_of::<WsaBuf>());
    assert!(std::mem::offset_of!(Buffer, buf) == std::mem::offset_of!(WsaBuf, buf));
};

unsafe fn id(
    address: &libc::sockaddr_storage,
    len: libc::socklen_t,
    data: &mut [u8; 28],
) -> Result<Buffer, u32> {
    let mut bytes = data.len() as i32;
    posix_to_win_sockaddr(
        std::ptr::from_ref(address).cast(),
        len,
        data.as_mut_ptr(),
        &mut bytes,
    )?;
    Ok(Buffer {
        len: bytes as u32,
        reserved: 0,
        buf: data.as_mut_ptr(),
    })
}

const CF_ACCEPT: i32 = 0;
const CF_REJECT: i32 = 1;
const CF_DEFER: i32 = 2;

unsafe fn decide(request: &Request, callback: usize, context: usize) -> Result<i32, u32> {
    crate::misc::mswsock::storage::readable(callback as *const u8, 1)?;
    if crate::is_unregistered_host_text(callback) {
        return Err(WSAEFAULT);
    }
    let mut local: libc::sockaddr_storage = std::mem::zeroed();
    let mut size = std::mem::size_of_val(&local) as libc::socklen_t;
    if libc::getsockname(
        request.fd.as_raw_fd(),
        std::ptr::from_mut(&mut local).cast(),
        &mut size,
    ) != 0
    {
        return Err(last_errno_wsa());
    }

    let mut remote_data = [0; 28];
    let mut local_data = [0; 28];
    let mut caller = id(&request.peer, request.len, &mut remote_data)?;
    let mut callee = id(&local, size, &mut local_data)?;
    let mut reply = Buffer::default();
    let mut group = 0u32;
    // Microsoft Learn WSAAccept: TCP has no connect-time caller data or
    // QoS negotiation. A zero-sized reply means no callee data support.
    let response = crate::call_guest8(
        callback,
        std::ptr::from_mut(&mut caller) as u64,
        0,
        0,
        0,
        std::ptr::from_mut(&mut callee) as u64,
        std::ptr::from_mut(&mut reply) as u64,
        std::ptr::from_mut(&mut group) as u64,
        context as u64,
    ) as i32;
    match response {
        CF_ACCEPT if group != 0 || reply.len != 0 => {
            log::warn!(
                "WSAAccept: unsupported group {group} or connect-time reply length {}",
                reply.len
            );
            Err(WSAEOPNOTSUPP)
        }
        CF_ACCEPT | CF_DEFER => Ok(response),
        CF_REJECT => Err(WSAECONNREFUSED),
        // Follow the documented invalid-decision error. Wine 12.0-rc2
        // currently reports WSAENOTSOCK in its default case.
        _ => Err(WSAEINVAL),
    }
}

unsafe fn next(s: usize, meta: &SocketMeta) -> Result<Request, u32> {
    loop {
        let mut peer = std::mem::zeroed::<libc::sockaddr_storage>();
        let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
        match try_accept_nonblocking(s, meta.fd, Attempt::Synchronous, &mut peer, &mut len) {
            Ok(fd) => {
                return Ok(Request {
                    fd: OwnedFd::from_raw_fd(fd),
                    peer,
                    len,
                })
            }
            Err(libc::EINTR) => continue,
            Err(libc::EWOULDBLOCK) if !meta.nonblocking() => {
                blocking::wait(s, meta.fd, libc::POLLIN, Some(libc::SO_RCVTIMEO))?;
            }
            Err(e) => return Err(errno_to_wsa(e)),
        }
    }
}

unsafe fn accept_inner(
    s: usize,
    addr: *mut u8,
    addrlen: *mut i32,
    callback: usize,
    context: usize,
) -> Result<usize, u32> {
    let meta = lookup_meta(s).ok_or(WSAENOTSOCK)?;
    let request = next(s, &meta)?;
    if !addr.is_null() && !addrlen.is_null() {
        posix_to_win_sockaddr(
            std::ptr::from_ref(&request.peer).cast(),
            request.len,
            addr,
            addrlen,
        )?;
    }
    let decision = if callback == 0 {
        CF_ACCEPT
    } else {
        decide(&request, callback, context)?
    };
    // The callback can close the listener or finish WSACleanup. Do not
    // publish a socket into another startup generation after returning.
    let _gate = STARTUP_GATE.lock().unwrap();
    if !lookup_meta(s).is_some_and(|current| Arc::ptr_eq(&current.shared, &meta.shared)) {
        return Err(WSAENOTSOCK);
    }
    if decision == CF_DEFER {
        meta.shared.deferred.put(request)?;
        return Err(WSATRY_AGAIN);
    }
    let fd = request.fd.into_raw_fd();
    let child = register_fd(
        fd,
        meta.family,
        meta.sock_type,
        meta.protocol,
        meta.overlapped,
        Some(&meta),
    );
    EVENT_SELECT.inner.lock().unwrap().inherit(s, child, fd);
    Ok(child)
}

pub(super) unsafe fn accept(
    s: usize,
    addr: *mut u8,
    addrlen: *mut i32,
    callback: usize,
    context: usize,
) -> usize {
    let result = accept_inner(s, addr, addrlen, callback, context);
    // WSATRY_AGAIN is the documented exception to re-enabling FD_ACCEPT
    // (Microsoft Learn WSAEventSelect / WSAAsyncSelect).
    if result != Err(WSATRY_AGAIN) {
        event_select_rearm_accept(s);
    }
    result.unwrap_or_else(|code| err(code, INVALID_SOCKET))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    // Synthetic queue entries pair real unbound descriptors with test-only
    // peer records. No bind, listen, connect, send or receive takes place.
    unsafe fn enqueue(listener: usize, family: u16) -> (i32, Vec<u8>) {
        let meta = lookup_meta(listener).unwrap();
        let fd = libc::socket(meta.family, libc::SOCK_STREAM, libc::IPPROTO_TCP);
        assert!(fd >= 0);
        let mut caller = vec![0; if family == AF_INET { 16 } else { 28 }];
        caller[..2].copy_from_slice(&family.to_le_bytes());
        caller[2..4].copy_from_slice(&52123u16.to_be_bytes());
        if family == AF_INET {
            caller[4..8].copy_from_slice(&[192, 0, 2, 5]);
        } else {
            caller[8..24].copy_from_slice(&"2001:db8::5".parse::<Ipv6Addr>().unwrap().octets());
        }
        let (peer, len) = win_to_posix_sockaddr(caller.as_ptr(), caller.len() as i32).unwrap();
        meta.shared
            .deferred
            .put(Request {
                fd: OwnedFd::from_raw_fd(fd),
                peer,
                len,
            })
            .unwrap();
        (fd, caller)
    }

    #[derive(Default)]
    struct Context {
        decision: i32,
        group: u32,
        close: Option<usize>,
        calls: usize,
        caller: Vec<u8>,
        callee: Vec<u8>,
        empty: bool,
    }

    unsafe fn snapshot(value: u64) -> Vec<u8> {
        let id = (value as *const Buffer).read_unaligned();
        std::slice::from_raw_parts(id.buf, id.len as usize).to_vec()
    }

    unsafe extern "win64" fn condition(
        caller: u64,
        data: u64,
        qos: u64,
        group_qos: u64,
        callee: u64,
        reply: u64,
        group: u64,
        context: u64,
    ) -> u64 {
        let ctx = &mut *(context as *mut Context);
        ctx.calls += 1;
        ctx.caller = snapshot(caller);
        ctx.callee = snapshot(callee);
        let buffer = (reply as *const Buffer).read_unaligned();
        ctx.empty = data == 0
            && qos == 0
            && group_qos == 0
            && buffer.buf.is_null()
            && buffer.len == 0
            && buffer.reserved == 0
            && (group as *const u32).read_unaligned() == 0;
        (group as *mut u32).write_unaligned(ctx.group);
        if let Some(listener) = ctx.close.take() {
            closesocket(listener);
        }
        ctx.decision as u64
    }

    unsafe fn invoke(listener: usize, addr: *mut u8, len: *mut i32, ctx: &mut Context) -> usize {
        let callback = condition as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        WSAAccept(
            listener,
            addr,
            len,
            callback as *mut c_void,
            std::ptr::from_mut(ctx) as usize,
        )
    }

    #[test]
    fn conditional_accept_defers_and_retries_the_same_peer_across_aliases() {
        unsafe {
            for family in [AF_INET, AF_INET6] {
                let s = socket(family.into(), libc::SOCK_STREAM, 0);
                let mut info = [0; 372];
                assert_eq!(
                    WSADuplicateSocketA(s, std::process::id(), info.as_mut_ptr()),
                    0
                );
                let duplicate = WSASocketA(-1, -1, -1, info.as_ptr().cast(), 0, 1);
                assert_ne!(duplicate, INVALID_SOCKET);
                let (fd, peer) = enqueue(s, family);
                let mut bytes = [0xa5; 35];
                let addr = bytes.as_mut_ptr().add(1);
                let len = addr.add(28).cast::<i32>();
                len.write_unaligned(28);
                let mut ctx = Context {
                    decision: CF_DEFER,
                    ..Context::default()
                };
                assert_eq!(invoke(s, addr, len, &mut ctx), INVALID_SOCKET);
                assert_eq!(WSAGetLastError(), WSATRY_AGAIN as i32);
                assert!(ctx.empty);
                assert_eq!(ctx.calls, 1);
                assert_eq!(ctx.caller, peer);
                assert_eq!(ctx.callee.len(), peer.len());
                assert_eq!(ctx.callee[..2], family.to_le_bytes());
                assert_eq!(len.read_unaligned() as usize, peer.len());
                assert_eq!(&bytes[1..1 + peer.len()], &peer);
                assert_eq!((bytes[0], bytes[34]), (0xa5, 0xa5));
                assert_eq!(closesocket(s), 0);
                assert!(libc::fcntl(fd, libc::F_GETFD) >= 0);
                ctx.decision = CF_ACCEPT;
                let child = invoke(duplicate, null_mut(), null_mut(), &mut ctx);
                assert_ne!(child, INVALID_SOCKET);
                assert_eq!(ctx.calls, 2);
                assert_eq!(ctx.caller, peer);
                assert_eq!(lookup_fd(child), Some(fd));
                assert!(lookup_meta(child).unwrap().connected());
                assert_eq!(closesocket(duplicate), 0);
                assert_eq!(closesocket(child), 0);
                assert_eq!(libc::fcntl(fd, libc::F_GETFD), -1);
            }
        }
    }

    #[test]
    fn conditional_accept_closes_rejected_requests_and_allows_reentrant_close() {
        unsafe {
            for (decision, group, close, expected) in [
                (CF_REJECT, 0, false, WSAECONNREFUSED),
                (5, 0, false, WSAEINVAL),
                (CF_ACCEPT, 2, false, WSAEOPNOTSUPP),
                (CF_ACCEPT, 0, true, WSAENOTSOCK),
                (CF_DEFER, 0, true, WSAENOTSOCK),
            ] {
                let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
                let (fd, _) = enqueue(s, AF_INET);
                let mut ctx = Context {
                    decision,
                    group,
                    close: close.then_some(s),
                    ..Context::default()
                };
                assert_eq!(invoke(s, null_mut(), null_mut(), &mut ctx), INVALID_SOCKET);
                assert_eq!(WSAGetLastError(), expected as i32);
                assert_eq!(ctx.calls, 1);
                assert_eq!(libc::fcntl(fd, libc::F_GETFD), -1);
                if !close {
                    assert_eq!(closesocket(s), 0);
                }
                assert!(lookup_meta(s).is_none());
            }
        }
    }

    #[test]
    fn short_addresses_do_not_invoke_the_condition_or_publish_a_handle() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let (fd, _) = enqueue(s, AF_INET);
            let mut ctx = Context::default();
            let mut bytes = [0xa5; 16];
            let mut len = 15;
            assert_eq!(
                invoke(s, bytes.as_mut_ptr(), &mut len, &mut ctx),
                INVALID_SOCKET
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(len, 15);
            assert_eq!(bytes, [0xa5; 16]);
            assert_eq!(ctx.calls, 0);
            assert_eq!(libc::fcntl(fd, libc::F_GETFD), -1);
            let (invalid, _) = enqueue(s, AF_INET);
            assert_eq!(
                WSAAccept(s, null_mut(), null_mut(), 1usize as *mut c_void, 0),
                INVALID_SOCKET
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(libc::fcntl(invalid, libc::F_GETFD), -1);
            let (queued, _) = enqueue(s, AF_INET);
            assert_eq!(closesocket(s), 0);
            assert_eq!(libc::fcntl(queued, libc::F_GETFD), -1);
        }
    }

    #[test]
    fn defer_preserves_event_latch_and_retry_inherits_selection() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let event = WSACreateEvent();
            assert!(!event.is_null());
            assert_eq!(WSAEventSelect(s, event, FD_ACCEPT), 0);
            // Model a single FD_ACCEPT delivery without a listening host socket.
            EVENT_SELECT
                .inner
                .lock()
                .unwrap()
                .entries
                .get_mut(&s)
                .unwrap()
                .accept_fired = true;
            let (fd, _) = enqueue(s, AF_INET);
            let mut ctx = Context {
                decision: CF_DEFER,
                ..Context::default()
            };
            assert_eq!(invoke(s, null_mut(), null_mut(), &mut ctx), INVALID_SOCKET);
            assert_eq!(WSAGetLastError(), WSATRY_AGAIN as i32);
            assert!(EVENT_SELECT.inner.lock().unwrap().entries[&s].accept_fired);
            let child = WSAAccept(s, null_mut(), null_mut(), null_mut(), 0);
            assert_eq!(lookup_fd(child), Some(fd));
            assert!(is_guest_nonblocking(child));
            {
                let state = EVENT_SELECT.inner.lock().unwrap();
                assert!(!state.entries[&s].accept_fired);
                assert_eq!(state.entries[&child].event, event as usize);
                assert_eq!(state.entries[&child].mask, FD_ACCEPT);
            }
            assert_eq!(closesocket(child), 0);
            assert_eq!(closesocket(s), 0);
            assert_ne!(WSACloseEvent(event), FALSE);
        }
    }

    #[test]
    fn deferred_peers_feed_plain_accept_and_acceptex_at_readiness() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_STREAM, 0);
            let (fd, _) = enqueue(s, AF_INET);
            let mut ctx = Context {
                decision: CF_DEFER,
                ..Context::default()
            };
            assert_eq!(invoke(s, null_mut(), null_mut(), &mut ctx), INVALID_SOCKET);
            let child = super::super::accept(s, null_mut(), null_mut());
            assert_eq!(lookup_fd(child), Some(fd));
            assert_eq!(closesocket(child), 0);

            let (queued, expected) = enqueue(s, AF_INET);
            let listener = lookup_fd(s).unwrap();
            let mut peer = std::mem::zeroed();
            let mut len = 0;
            assert_eq!(
                try_accept_nonblocking(s, listener, Attempt::SubmitAcceptEx, &mut peer, &mut len),
                Err(libc::EWOULDBLOCK)
            );
            let cfd =
                try_accept_nonblocking(s, listener, Attempt::PollAcceptEx, &mut peer, &mut len)
                    .unwrap();
            assert_eq!(cfd, queued);
            let mut bytes = [0; 28];
            let caller = id(&peer, len, &mut bytes).unwrap();
            assert_eq!(&bytes[..caller.len as usize], &expected);
            assert_eq!(libc::close(cfd), 0);
            assert_eq!(closesocket(s), 0);
        }
    }
}
