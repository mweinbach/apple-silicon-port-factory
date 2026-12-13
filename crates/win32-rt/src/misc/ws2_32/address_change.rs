//! One-shot local address and route notifications. Wine 12.0-rc2 include/winsock2.h,
//! server/sock.c and dlls/ws2_32/{socket,tests/sock}.c. Copyright (C)
//! 1993-1997 John Brezak, Erik Bos, Alex Korobka, 1999 Marcus Meissner,
//! Ove Kåven, 2001 Stefan Leichter, 2002 Martin Wilck, 2004 Hans Leidekker,
//! 2005 Thomas Kho, 2006-2008 Kai Blin, 2008 Jeff Zaroyko and 2017 Dmitry
//! Timoshkov. LGPL-2.1-or-later.
//!
//! Microsoft Learn Winsock IOCTLs and WSAEventSelect specify an edge
//! triggered notification. NSI samples the local list passively. A change
//! reversed between samples may therefore go undetected.

use super::*;
use crate::misc::{mswsock::storage::writable, nsi};
use std::sync::mpsc;

pub(super) const ADDRESS_LIST: u32 = 0x2800_0017;
pub(super) const ROUTING_INTERFACE: u32 = 0x8800_0015;
pub(super) const ROUTING_BIT: usize = 8;
pub(super) const EVENT_BIT: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Topic {
    Addresses,
    Routes,
}

impl Topic {
    fn fingerprint(self, family: u16) -> Result<u64, u32> {
        match self {
            Self::Addresses => nsi::address_fingerprint(family),
            Self::Routes => nsi::route_fingerprint(family),
        }
    }

    fn event(self) -> usize {
        match self {
            Self::Addresses => EVENT_BIT,
            Self::Routes => ROUTING_BIT,
        }
    }
}

// Microsoft Learn explicitly permits the provider to treat every supplied
// destination as a wildcard and notify on any routing change. Validate the
// sockaddr once and retain only the family and a keyed routing-table digest.
pub(super) unsafe fn routing(
    meta: &SocketMeta,
    input: *const c_void,
    length: u32,
) -> Result<Topic, u32> {
    use crate::misc::mswsock::storage::{read, readable};
    if length < 16 {
        return Err(WSAEINVAL);
    }
    let family = read(input.cast::<u16>())?;
    if family != posix_af_to_win(meta.family) {
        return Err(WSAEAFNOSUPPORT);
    }
    let expected = match family {
        AF_INET => 16,
        AF_INET6 => 28,
        _ => return Err(WSAEAFNOSUPPORT),
    };
    if length < expected {
        return Err(WSAEINVAL);
    }
    readable(input.cast::<u8>(), expected)?;
    Ok(Topic::Routes)
}

enum Target {
    Event(Arc<event_control::Selection>),
    Blocking(mpsc::Sender<usize>),
    Overlapped {
        address: usize,
        routine: usize,
        thread: Option<Arc<crate::thread::ThreadObj>>,
        binding: Arc<IoCompletionBinding>,
    },
}

struct Request {
    socket: usize,
    tid: u32,
    family: u16,
    topic: Topic,
    digest: u64,
    sequence: u64,
    target: Target,
}

impl Request {
    fn finish(self, status: usize, notify: bool) {
        match self.target {
            Target::Event(selection) => {
                if notify && status == STATUS_SUCCESS {
                    selection.network_changed(self.topic.event());
                }
            }
            Target::Blocking(sender) => {
                let _ = sender.send(status);
            }
            Target::Overlapped {
                address,
                routine,
                thread,
                binding,
            } => {
                if !notify {
                    abort_silently(address);
                    return;
                }
                if writable(address as *mut OVERLAPPED, 1).is_ok() {
                    unsafe {
                        finish_overlapped_op(
                            self.socket,
                            address,
                            routine,
                            Some(&binding),
                            thread.as_ref(),
                            self.tid,
                            status,
                            0,
                            0,
                            false,
                        );
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Registry {
    pending: Vec<Request>,
    watch: Option<nsi::ChangeWatch>,
    last: u64,
    completing: HashMap<usize, usize>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));
static FINISHED: Condvar = Condvar::new();

// A request may be claimed by a change, cancellation or socket cleanup.
// Deliver outside both the NSI and socket locks. A close waits until any
// concurrent completion on its own socket has released the guest pointer.
fn complete(predicate: impl Fn(&Request) -> bool, status: usize, notify: bool) -> bool {
    let batch: Vec<_> = {
        let mut state = REGISTRY.lock().unwrap();
        let batch: Vec<_> = state.pending.extract_if(.., |req| predicate(req)).collect();
        if state.pending.is_empty() {
            state.watch = None;
        }
        for req in &batch {
            *state.completing.entry(req.socket).or_default() += 1;
        }
        batch
    };
    let any = !batch.is_empty();
    for request in batch {
        let s = request.socket;
        request.finish(status, notify);
        let mut state = REGISTRY.lock().unwrap();
        let count = state.completing.get_mut(&s).unwrap();
        *count -= 1;
        if *count == 0 {
            state.completing.remove(&s);
            FINISHED.notify_all();
        }
    }
    any
}

pub(super) fn cancel_io(s: usize, ov: usize, tid: u32, ex: bool) -> bool {
    complete(
        |req| {
            if req.socket != s {
                return false;
            }
            match req.target {
                Target::Overlapped { address, .. } => {
                    if ex {
                        ov == 0 || ov == address
                    } else {
                        req.tid == tid
                    }
                }
                Target::Blocking(_) => ex && ov == 0,
                Target::Event(_) => false,
            }
        },
        STATUS_CANCELLED,
        true,
    )
}

pub(super) fn close(matches: &impl Fn(usize) -> bool, notify: bool) {
    complete(|req| matches(req.socket), STATUS_CANCELLED, notify);
    let mut state = REGISTRY.lock().unwrap();
    while state.completing.keys().any(|&s| matches(s)) {
        state = FINISHED.wait(state).unwrap();
    }
}

pub(super) fn thread_io_pending(tid: u32) -> bool {
    REGISTRY
        .lock()
        .unwrap()
        .pending
        .iter()
        .any(|req| req.tid == tid && !matches!(req.target, Target::Event(_)))
}

fn publish(topic: Topic, family: u16, through: u64, digest: u64) {
    complete(
        |req| {
            req.sequence <= through
                && req.topic == topic
                && req.family == family
                && req.digest != digest
        },
        STATUS_SUCCESS,
        true,
    );
}

fn poll() {
    for topic in [Topic::Addresses, Topic::Routes] {
        for family in [AF_INET, AF_INET6] {
            let through = {
                let state = REGISTRY.lock().unwrap();
                if !state
                    .pending
                    .iter()
                    .any(|req| req.topic == topic && req.family == family)
                {
                    continue;
                }
                state.last
            };
            // A request may arrive while NSI takes its snapshot. Never
            // complete it against an older sample or a failed observation.
            if let Ok(digest) = topic.fingerprint(family) {
                publish(topic, family, through, digest);
            }
        }
    }
}

pub(super) unsafe fn request(
    s: usize,
    meta: &SocketMeta,
    topic: Topic,
    bytes: *mut u32,
    ov: *mut OVERLAPPED,
    routine: usize,
) -> Result<(), u32> {
    writable(bytes, 1)?;
    let family = posix_af_to_win(meta.family);
    if !matches!(family, AF_INET | AF_INET6) {
        return Err(WSAEAFNOSUPPORT);
    }
    let mut wait = None;
    let target = if ov.is_null() {
        if routine != 0 {
            return Err(WSAEINVAL);
        }
        if meta.nonblocking() {
            Target::Event(meta.selection.clone())
        } else {
            let (send, receive) = mpsc::channel();
            wait = Some(receive);
            Target::Blocking(send)
        }
    } else {
        writable(ov, 1)?;
        if routine == 0 {
            let event = std::ptr::addr_of!((*ov).h_event).read_unaligned() as usize & !1;
            if event != 0
                && crate::handles::get_as::<crate::handles::Event>(event as HANDLE).is_none()
            {
                return Err(WSAEINVAL);
            }
        }
        Target::Overlapped {
            address: ov as usize,
            routine,
            thread: (routine != 0).then(crate::thread::ensure_current_thread_object),
            binding: lookup_io_completion_binding(s as HANDLE).ok_or(WSAENOTSOCK)?,
        }
    };
    let digest = topic.fingerprint(family).map_err(|code| match code {
        err::ERROR_NOT_ENOUGH_MEMORY => WSAENOBUFS,
        err::ERROR_NOT_SUPPORTED => WSAEOPNOTSUPP,
        _ => WSAENETDOWN,
    })?;
    {
        let mut state = REGISTRY.lock().unwrap();
        if lookup_fd(s) != Some(meta.fd) {
            return Err(WSAENOTSOCK);
        }
        if !ov.is_null() && state.pending.iter().any(|req| {
            matches!(req.target, Target::Overlapped { address, .. } if address == ov as usize)
        }) {
            return Err(WSAEINVAL);
        }
        let sequence = state.last.checked_add(1).ok_or(WSAENOBUFS)?;
        state.pending.try_reserve(1).map_err(|_| WSAENOBUFS)?;
        if state.watch.is_none() {
            state.watch = Some(nsi::watch_changes(poll).map_err(|_| WSAENOBUFS)?);
        }
        if let Target::Event(selection) = &target {
            // Reissuing the IOCTL arms one fresh edge for the endpoint.
            state.pending.retain(|req| {
                req.topic != topic
                    || !matches!(&req.target, Target::Event(prior) if Arc::ptr_eq(prior, selection))
            });
        } else if !ov.is_null() {
            prepare_socket_pending(s, ov, routine);
        }
        state.last = sequence;
        state.pending.push(Request {
            socket: s,
            tid: crate::teb::thread_id(),
            family,
            topic,
            digest,
            sequence,
            target,
        });
    }
    if let Some(receiver) = wait {
        if receiver.recv() != Ok(STATUS_SUCCESS) {
            return Err(WSA_OPERATION_ABORTED);
        }
        writable(bytes, 1)?;
        bytes.write_unaligned(0);
        Ok(())
    } else if ov.is_null() {
        Err(WSAEWOULDBLOCK)
    } else {
        Err(WSA_IO_PENDING)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        CancelIo, CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus,
    };
    use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};
    use std::ptr::null_mut;

    unsafe fn open() -> usize {
        let s = WSASocketW(AF_INET.into(), libc::SOCK_DGRAM, 0, std::ptr::null(), 0, 1);
        assert_ne!(s, INVALID_SOCKET);
        s
    }

    unsafe fn arm(s: usize, ov: *mut OVERLAPPED, bytes: *mut u32) -> i32 {
        WSAIoctl(
            s,
            ADDRESS_LIST,
            null_mut(),
            0,
            null_mut(),
            0,
            bytes,
            ov.cast(),
            null_mut(),
        )
    }

    fn snapshot(s: usize) -> Option<(u64, u64)> {
        REGISTRY
            .lock()
            .unwrap()
            .pending
            .iter()
            .find(|req| req.socket == s)
            .map(|r| (r.sequence, r.digest))
    }

    #[test]
    fn one_shot_ignores_older_snapshots_and_silently_aborts_on_cleanup() {
        unsafe {
            let s = open();
            let event = WSACreateEvent();
            let mut storage = [0xa5u8; std::mem::size_of::<OVERLAPPED>() + 2];
            let ov = storage.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            ov.write_unaligned(std::mem::zeroed());
            std::ptr::addr_of_mut!((*ov).h_event).write_unaligned(event);
            let mut bytes = u32::MAX;
            assert_eq!(arm(s, ov, null_mut()), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(arm(s, 1usize as *mut _, &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(WSASetEvent(event), TRUE);
            assert_eq!(arm(s, ov, &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(bytes, u32::MAX);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(arm(s, ov, &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            let tid = crate::teb::thread_id();
            assert!(thread_io_pending(tid));
            let (sequence, digest) = snapshot(s).unwrap();
            publish(Topic::Addresses, AF_INET6, sequence, !digest);
            publish(Topic::Addresses, AF_INET, sequence, digest);
            publish(Topic::Addresses, AF_INET, sequence - 1, !digest);
            assert_eq!(load_ov_internal(ov), STATUS_PENDING);
            assert_eq!(
                WSAGetOverlappedResult(s, ov, &mut bytes, FALSE, null_mut()),
                FALSE
            );
            assert_eq!(WSAGetLastError(), WSA_IO_INCOMPLETE as i32);
            publish(Topic::Addresses, AF_INET, sequence, !digest);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            let mut flags = u32::MAX;
            assert_eq!(
                WSAGetOverlappedResult(s, ov, &mut bytes, FALSE, &mut flags),
                TRUE
            );
            assert_eq!((bytes, flags), (0, 0));
            assert!(!thread_io_pending(tid));
            assert_eq!(snapshot(s), None);

            assert_eq!(arm(s, ov, &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(CancelIoEx(s as HANDLE, ov), TRUE);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(load_ov_internal(ov), STATUS_CANCELLED);
            assert_eq!(arm(s, ov, &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            let detached = SOCKETS.lock().unwrap().remove(&s).unwrap();
            release_cleanup_sockets(HashMap::from([(s, detached)]));
            assert_eq!(load_ov_internal(ov), STATUS_CANCELLED);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(snapshot(s), None);
            assert_eq!(WSACloseEvent(event), TRUE);
            assert_eq!((storage[0], storage[storage.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn nonblocking_address_event_survives_late_selection_and_needs_rearming() {
        unsafe {
            let s = open();
            let ev = WSACreateEvent();
            let mut bytes = u32::MAX;
            let mut nonblock = 1;
            assert_eq!(ioctlsocket(s, 0x8004_667eu32 as i32, &mut nonblock), 0);
            assert_eq!(arm(s, null_mut(), &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEWOULDBLOCK as i32);
            let (id, digest) = snapshot(s).unwrap();
            publish(Topic::Addresses, AF_INET, id, !digest);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(WSAEventSelect(s, ev, 1 << EVENT_BIT), 0);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let mut events = WsaNetworkEvents::default();
            assert_eq!(WSAEnumNetworkEvents(s, ev, &mut events), 0);
            assert_eq!(events.l_network_events, 1 << EVENT_BIT);
            assert_eq!(events.i_error_code[EVENT_BIT], 0);
            publish(Topic::Addresses, AF_INET, id, !digest);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(arm(s, null_mut(), &mut bytes), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEWOULDBLOCK as i32);
            let (id, digest) = snapshot(s).unwrap();
            publish(Topic::Addresses, AF_INET, id, !digest);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(closesocket(s), 0);
            assert_eq!(WSACloseEvent(ev), TRUE);
        }
    }

    #[test]
    fn cancel_and_close_deliver_exactly_one_aborted_completion_each() {
        unsafe {
            let s = open();
            let port = CreateIoCompletionPort(s as HANDLE, null_mut(), 0x1234_5678, 0);
            assert!(!port.is_null());
            let mut ov: OVERLAPPED = std::mem::zeroed();
            for close in [false, true] {
                let mut n = u32::MAX;
                assert_eq!(arm(s, &mut ov, &mut n), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
                if close {
                    assert_eq!(closesocket(s), 0);
                } else {
                    assert_eq!(CancelIo(s as HANDLE), TRUE);
                }
                let mut key = 0;
                let mut packet = null_mut();
                assert_eq!(
                    GetQueuedCompletionStatus(port, &mut n, &mut key, &mut packet, 100),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), WSA_OPERATION_ABORTED);
                assert_eq!(
                    (n, key, packet),
                    (0, 0x1234_5678, std::ptr::from_mut(&mut ov))
                );
                assert_eq!(
                    GetQueuedCompletionStatus(port, &mut n, &mut key, &mut packet, 0),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), WAIT_TIMEOUT);
                assert!(packet.is_null());
            }
            assert_eq!(CloseHandle(port), TRUE);
        }
    }

    #[test]
    fn blocking_wait_releases_registry_and_wakes_on_change_or_close() {
        for close in [false, true] {
            let s = unsafe { open() };
            let worker = std::thread::spawn(move || unsafe {
                let mut n = u32::MAX;
                (arm(s, null_mut(), &mut n), WSAGetLastError(), n)
            });
            let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while snapshot(s).is_none()
                && !worker.is_finished()
                && std::time::Instant::now() < until
            {
                std::thread::yield_now();
            }
            let current = snapshot(s);
            if !close {
                if let Some((sequence, digest)) = current {
                    publish(Topic::Addresses, AF_INET, sequence, !digest);
                }
            }
            assert_eq!(unsafe { closesocket(s) }, 0);
            let result = worker.join().unwrap();
            assert!(current.is_some());
            if close {
                assert_eq!(
                    result,
                    (SOCKET_ERROR, WSA_OPERATION_ABORTED as i32, u32::MAX)
                );
            } else {
                assert_eq!(result, (0, 0, 0));
            }
        }
    }

    #[test]
    fn wildcard_route_and_address_subscriptions_arm_independently() {
        unsafe {
            let s = open();
            let ev = WSACreateEvent();
            let both = (1 << EVENT_BIT) | (1 << ROUTING_BIT);
            assert_eq!(WSAEventSelect(s, ev, both), 0);
            let mut raw = [0u8; 18];
            let addr = raw.as_mut_ptr().add(1);
            let mut n = u32::MAX;
            let route = |input, len, n| {
                WSAIoctl(
                    s,
                    ROUTING_INTERFACE,
                    input,
                    len,
                    null_mut(),
                    0,
                    n,
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(route(1usize as *mut _, 16, &mut n), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            addr.cast::<u16>().write_unaligned(AF_INET6);
            assert_eq!(route(addr.cast(), 16, &mut n), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEAFNOSUPPORT as i32);
            addr.cast::<u16>().write_unaligned(AF_INET);
            assert_eq!(route(addr.cast(), 15, &mut n), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(route(addr.cast(), 16, &mut n), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEWOULDBLOCK as i32);
            let (id, digest) = snapshot(s).unwrap();
            assert_eq!(arm(s, null_mut(), &mut n), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEWOULDBLOCK as i32);
            let mut events = WsaNetworkEvents::default();
            publish(Topic::Routes, AF_INET, id, digest);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            publish(Topic::Routes, AF_INET, id, !digest);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(WSAEnumNetworkEvents(s, ev, &mut events), 0);
            assert_eq!(events.l_network_events, 1 << ROUTING_BIT);
            let (id, digest) = snapshot(s).unwrap();
            publish(Topic::Addresses, AF_INET, id, !digest);
            assert_eq!(WSAEnumNetworkEvents(s, ev, &mut events), 0);
            assert_eq!(events.l_network_events, 1 << EVENT_BIT);
            assert!(snapshot(s).is_none());
            assert_eq!(closesocket(s), 0);
            assert_eq!(WSACloseEvent(ev), TRUE);
        }
    }

    #[test]
    fn address_apc_keeps_issuing_thread_and_ignores_event() {
        use std::sync::atomic::AtomicUsize;
        static RESULT: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn done(code: u32, n: u32, ov: usize, flags: u32) {
            RESULT.store(
                if (code, n, flags) == (0, 0, 0) {
                    ov
                } else {
                    usize::MAX
                },
                Ordering::Release,
            );
        }
        unsafe {
            let s = open();
            let ev = WSACreateEvent();
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.h_event = ev;
            let mut n = u32::MAX;
            RESULT.store(0, Ordering::Release);
            let p = std::ptr::from_mut(&mut ov);
            assert_eq!(
                WSAIoctl(
                    s,
                    ADDRESS_LIST,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    &mut n,
                    p.cast(),
                    done as *const () as *mut c_void
                ),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            let (id, digest) = snapshot(s).unwrap();
            std::thread::spawn(move || publish(Topic::Addresses, AF_INET, id, !digest))
                .join()
                .unwrap();
            assert_eq!(RESULT.load(Ordering::Acquire), 0);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(
                crate::kernel32::time::SleepEx(200, TRUE),
                WAIT_IO_COMPLETION
            );
            assert_eq!(RESULT.load(Ordering::Acquire), p as usize);
            assert_eq!(closesocket(s), 0);
            assert_eq!(WSACloseEvent(ev), TRUE);
        }
    }
}
