//! Extended resolver layout and completion semantics based on Wine 12.0-rc2
//! dlls/ws2_32/protocol.c, tests/protocol.c and include/{ws2def,winsock2}.h.
//! Copyright (C) 2001 Stefan Leichter, 2004 Hans Leidekker,
//! 2005 Marcus Meissner, 2006-2008 Kai Blin. LGPL-2.1-or-later.
//!
//! Tcpip serves address resolution. The separate Network Location Awareness
//! namespace is available through WSALookupService. Resolver cancellation
//! and deadlines arbitrate ownership of guest memory separately from the
//! host's synchronous getaddrinfo call.
use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

pub(super) const NS_DNS: u32 = 12;
const WSA_INVALID_HANDLE: u32 = 6;
const WSAEINPROGRESS: u32 = 10036;
const WSA_E_CANCELLED: u32 = 10111;

// Winsock Tcpip namespace provider {22059D40-7E9E-11CF-AE5A-00AA00A7112B}.
pub(super) const TCPIP: [u8; 16] = [
    0x40, 0x9d, 0x05, 0x22, 0x9e, 0x7e, 0xcf, 0x11, 0xae, 0x5a, 0x00, 0xaa, 0x00, 0xa7, 0x11, 0x2b,
];

// NLA_NAMESPACE_GUID in the Windows SDK mswsock.h.
pub(super) const NS_NLA: u32 = 15;
pub(super) const NLA: [u8; 16] = [
    0x3a, 0x24, 0x42, 0x66, 0xa8, 0x3b, 0xa6, 0x4a, 0xba, 0xa5, 0x2e, 0x0b, 0xd7, 0x1f, 0xdd, 0x83,
];
const NLA_NAME: &[u8] = b"Network Location Awareness\0";

pub(super) unsafe fn providers(len: *mut u32, buf: *mut u8, wide: bool, extended: bool) -> i32 {
    use crate::misc::mswsock::storage::{read, writable};
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return err(WSANOTINITIALISED, SOCKET_ERROR);
    }
    let Ok(capacity) = read(len) else {
        return err(WSAEFAULT, SOCKET_ERROR);
    };
    if writable(len, 1).is_err() {
        return err(WSAEFAULT, SOCKET_ERROR);
    }
    // WSANAMESPACE_INFOEX adds a 16-byte BLOB. Neither provider has an
    // installation-time payload. Keep both headers before the strings.
    let mut entries = [(TCPIP, NS_DNS, &b"Tcpip\0"[..]), (NLA, NS_NLA, NLA_NAME)];
    if super::namespace::nla_first() {
        entries.swap(0, 1);
    }
    let header = if extended { 56 } else { 40 };
    let scale = if wide { 2 } else { 1 };
    let mut offset = header * entries.len();
    let required = offset + scale * entries.iter().map(|e| e.2.len()).sum::<usize>();
    len.write_unaligned(required as u32);
    if (capacity as usize) < required || writable(buf, required).is_err() {
        return err(WSAEFAULT, SOCKET_ERROR);
    }
    buf.write_bytes(0, required);
    for (i, (guid, namespace, name)) in entries.iter().enumerate() {
        let p = buf.add(i * header);
        p.cast::<[u8; 16]>().write_unaligned(*guid);
        p.add(16).cast::<u32>().write_unaligned(*namespace);
        p.add(20).cast::<BOOL>().write_unaligned(TRUE);
        let id = buf.add(offset);
        p.add(32).cast::<*mut u8>().write_unaligned(id);
        for (j, &ch) in name.iter().enumerate() {
            id.add(j * scale).write(ch);
        }
        offset += name.len() * scale;
    }
    entries.len() as i32
}

struct Request {
    name: Option<String>,
    service: Option<String>,
    hints: Option<AddrInfoHints>,
    wide: bool,
}

type Answer = Result<*mut WinAddrInfo, u32>;

impl Request {
    unsafe fn resolve(self) -> Answer {
        build_win_addrinfo(self.name, self.service, self.hints, self.wide, true)
    }

    unsafe fn wait(self, timeout: Option<Duration>) -> Answer {
        let Some(timeout) = timeout else {
            return self.resolve();
        };
        if timeout.is_zero() {
            return Err(WSAETIMEDOUT);
        }
        let permit = Permit::acquire()?;
        // A zero-capacity channel transfers sole ownership to the caller.
        // If the wait times out the producer reclaims any late result.
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        crate::kernel32::threadpool::submit(Box::new(move || {
            let _permit = permit;
            let answer = unsafe { self.resolve() }.map(|p| p as usize);
            if let Err(std::sync::mpsc::SendError(Ok(p))) = tx.send(answer) {
                unsafe { free_win_addrinfo(p as *mut WinAddrInfo, true) };
            }
        }));
        rx.recv_timeout(timeout)
            .map_err(|failure| match failure {
                std::sync::mpsc::RecvTimeoutError::Timeout => WSAETIMEDOUT,
                std::sync::mpsc::RecvTimeoutError::Disconnected => WSANO_RECOVERY,
            })?
            .map(|p| p as *mut WinAddrInfo)
    }
}

// Limit outstanding host jobs, including lookups still running after the
// guest has cancelled or timed out. One cancellation must not open a slot
// for an unlimited number of blocked resolver workers.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Permit {
    fn acquire() -> Result<Self, u32> {
        ACTIVE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 64).then_some(n + 1)
            })
            .map(|_| Permit)
            .map_err(|_| WSAENOBUFS)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Completion {
    ov: usize,
    result: usize,
    event: Option<Arc<crate::handles::Event>>,
    callback: usize,
    deadline: Option<Instant>,
}

static PENDING: LazyLock<Mutex<HashMap<usize, Completion>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicUsize = AtomicUsize::new(0x4ade_0001);
static WAKE: Condvar = Condvar::new();
// A timeout can hand a notification to the pool just before WSACleanup.
// Do not let it enter the guest in a later Winsock session.
static GENERATION: AtomicUsize = AtomicUsize::new(0);

pub(super) fn cleanup() {
    let mut pending = PENDING.lock().unwrap();
    GENERATION.fetch_add(1, Ordering::AcqRel);
    pending.clear();
    drop(pending);
    WAKE.notify_one();
}

// Removal and publication share a lock. After cancellation or final
// WSACleanup, a worker returning from libc cannot touch the guest buffers.
unsafe fn finish(key: usize, mut answer: Answer) -> bool {
    let mut pending = PENDING.lock().unwrap();
    let Some(completion) = pending.remove(&key) else {
        drop(pending);
        if let Ok(p) = answer {
            free_win_addrinfo(p, true);
        }
        return false;
    };
    let expired = completion
        .deadline
        .is_some_and(|deadline| Instant::now() >= deadline);
    if expired && !matches!(answer, Err(WSA_E_CANCELLED)) {
        if let Ok(p) = answer {
            free_win_addrinfo(p, true);
        }
        answer = Err(WSAETIMEDOUT);
    }
    let ov = completion.ov as *mut OVERLAPPED;
    let result = completion.result as *mut *mut WinAddrInfo;
    let (list, status) = match answer {
        Ok(p) => (p, 0),
        Err(code) => (std::ptr::null_mut(), code),
    };
    result.write_unaligned(list);
    // OVERLAPPED.Pointer aliases Offset and OffsetHigh on Win64. Publish
    // the address of the caller's result slot, including on lookup errors.
    ov.cast::<u8>()
        .add(16)
        .cast::<usize>()
        .write_unaligned(completion.result);
    store_ov_internal(ov, status as usize);
    let generation = GENERATION.load(Ordering::Acquire);
    drop(pending);
    if completion.deadline.is_some() {
        WAKE.notify_one();
    }
    if let Some(event) = completion.event {
        event.set();
    } else {
        let callback = completion.callback;
        let address = completion.ov;
        let notify = move || unsafe {
            if generation != GENERATION.load(Ordering::Acquire)
                || STARTUPS.load(Ordering::Acquire) <= 0
            {
                return;
            }
            crate::call_guest8(callback, status as u64, 0, address as u64, 0, 0, 0, 0, 0);
        };
        if status == WSAETIMEDOUT {
            // The deadline dispatcher is a native thread without guest TLS.
            crate::kernel32::threadpool::submit(Box::new(notify));
        } else {
            notify();
        }
    }
    true
}

// A single native wait covers every active deadline. No per-lookup timer
// threads and no pool worker is tied up sleeping for a deadline.
fn ensure_deadlines() -> Result<(), u32> {
    static STARTED: OnceLock<bool> = OnceLock::new();
    let started = STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("winsock-resolver-deadlines".into())
            .spawn(|| {
                let mut pending = PENDING.lock().unwrap();
                loop {
                    let next = pending
                        .iter()
                        .filter_map(|(&key, task)| task.deadline.map(|deadline| (deadline, key)))
                        .min();
                    let Some((deadline, key)) = next else {
                        pending = WAKE.wait(pending).unwrap();
                        continue;
                    };
                    let wait = deadline.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        drop(pending);
                        unsafe {
                            finish(key, Err(WSAETIMEDOUT));
                        }
                        pending = PENDING.lock().unwrap();
                    } else {
                        pending = WAKE.wait_timeout(pending, wait).unwrap().0;
                    }
                }
            })
            .is_ok()
    });
    if *started {
        Ok(())
    } else {
        Err(WSAENOBUFS)
    }
}

pub(super) unsafe fn cancel(handle: *mut HANDLE) -> i32 {
    if handle.is_null() || !finish(handle.read_unaligned() as usize, Err(WSA_E_CANCELLED)) {
        return err(WSA_INVALID_HANDLE, WSA_INVALID_HANDLE as i32);
    }
    0
}

pub(super) unsafe fn lookup(
    name: Option<String>,
    service: Option<String>,
    wide: bool,
    namespace: u32,
    provider: *const GUID,
    hints: *const c_void,
    result: *mut *mut c_void,
    timeout: *const WinTimeVal,
    ov: *mut OVERLAPPED,
    callback: usize,
    handle: *mut HANDLE,
) -> Result<(), u32> {
    if result.is_null() {
        return Err(WSAEFAULT);
    }
    result.write_unaligned(std::ptr::null_mut());
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return Err(WSANOTINITIALISED);
    }
    if !wide && (!timeout.is_null() || !ov.is_null() || callback != 0 || !handle.is_null()) {
        return Err(WSAEINVAL);
    }
    if ov.is_null() && callback != 0 {
        return Err(WSAEINVAL);
    }
    if !handle.is_null() {
        handle.write_unaligned(std::ptr::null_mut());
    }
    if name.is_none() && service.is_none() {
        return Err(WSAHOST_NOT_FOUND);
    }
    if !matches!(namespace, 0 | NS_DNS)
        || (!provider.is_null() && provider.cast::<[u8; 16]>().read_unaligned() != TCPIP)
    {
        return Err(WSATYPE_NOT_FOUND);
    }
    let hints = addrinfo_hints(hints);
    if hints.is_some_and(|h| h.ai_flags & !0x0008_0d0f != 0) {
        return Err(WSAEINVAL);
    }
    let request = Request {
        name,
        service,
        hints,
        wide,
    };
    let timeout = if timeout.is_null() {
        None
    } else {
        let t = timeout.read_unaligned();
        if t.tv_sec < 0 || !(0..1_000_000).contains(&t.tv_usec) {
            return Err(WSAEINVAL);
        }
        Some(Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000))
    };
    if ov.is_null() {
        let answer = request.wait(timeout)?;
        result.write_unaligned(answer.cast());
        return Ok(());
    }
    let event_handle = std::ptr::addr_of!((*ov).h_event).read_unaligned();
    let event = if callback == 0 {
        let event =
            crate::handles::get_as::<crate::handles::Event>(event_handle).ok_or(WSAEINVAL)?;
        if !event.manual_reset {
            return Err(WSAEINVAL);
        }
        Some(event)
    } else if !event_handle.is_null() {
        return Err(WSAEINVAL);
    } else {
        None
    };
    let permit = Permit::acquire()?;
    let deadline = if let Some(duration) = timeout {
        ensure_deadlines()?;
        Some(Instant::now().checked_add(duration).ok_or(WSAEINVAL)?)
    } else {
        None
    };
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut pending = PENDING.lock().unwrap();
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return Err(WSANOTINITIALISED);
    }
    if pending.values().any(|entry| entry.ov == ov as usize) {
        return Err(WSAEALREADY);
    }
    if let Some(event) = &event {
        event.reset();
    }
    store_ov_internal(ov, WSAEINPROGRESS as usize);
    if !handle.is_null() {
        handle.write_unaligned(key as HANDLE);
    }
    pending.insert(
        key,
        Completion {
            ov: ov as usize,
            result: result as usize,
            event,
            callback,
            deadline,
        },
    );
    drop(pending);
    if deadline.is_some() {
        WAKE.notify_one();
    }
    crate::kernel32::threadpool::submit(Box::new(move || {
        let _permit = permit;
        if !PENDING.lock().unwrap().contains_key(&key) {
            return;
        }
        let answer = if deadline.is_some_and(|d| Instant::now() >= d) {
            Err(WSAETIMEDOUT)
        } else {
            unsafe { request.resolve() }
        };
        unsafe {
            finish(key, answer);
        }
    }));
    Err(WSA_IO_PENDING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    struct Session;
    impl Session {
        unsafe fn start() -> Self {
            let mut info = [0u8; 408];
            assert_eq!(WSAStartup(0x202, info.as_mut_ptr()), 0);
            Self
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                WSACleanup();
            }
        }
    }

    fn numeric(family: u16) -> AddrInfoHints {
        AddrInfoHints {
            ai_flags: 0x0c,
            ai_family: family as i32,
            ai_socktype: 1,
            ai_protocol: 6,
        }
    }

    #[test]
    fn namespace_catalog_probes_and_round_trips_the_dns_provider() {
        unsafe {
            let _session = Session::start();
            type Enum = unsafe extern "win64" fn(*mut u32, *mut u8) -> i32;
            for (enumerate, header, wide) in [
                (WSAEnumNameSpaceProvidersA as Enum, 40, false),
                (WSAEnumNameSpaceProvidersW as Enum, 40, true),
                (WSAEnumNameSpaceProvidersExA as Enum, 56, false),
                (WSAEnumNameSpaceProvidersExW as Enum, 56, true),
            ] {
                let mut len_buf = [0u8; 6];
                let len = len_buf.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(enumerate(len, null_mut()), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                let required = len.read_unaligned() as usize;
                let scale = if wide { 2 } else { 1 };
                assert_eq!(required, 2 * header + (6 + NLA_NAME.len()) * scale);
                let mut buf = vec![0xa5; required + 2];
                let out = buf.as_mut_ptr().add(1);
                len.write_unaligned(required as u32 - 1);
                assert_eq!(enumerate(len, out), SOCKET_ERROR);
                assert!(buf.iter().all(|&ch| ch == 0xa5));
                assert_eq!(enumerate(len, out), 2);
                assert_eq!(out.cast::<[u8; 16]>().read_unaligned(), TCPIP);
                assert_eq!(out.add(16).cast::<u32>().read_unaligned(), NS_DNS);
                assert_eq!(out.add(20).cast::<BOOL>().read_unaligned(), TRUE);
                let name = out.add(32).cast::<*const u8>().read_unaligned();
                assert_eq!(name, out.add(2 * header));
                let name = if wide {
                    crate::strings::from_wide(name.cast())
                } else {
                    crate::strings::from_ansi(name)
                };
                assert_eq!(name, "Tcpip");
                let nla = out.add(header);
                assert_eq!(nla.cast::<[u8; 16]>().read_unaligned(), NLA);
                assert_eq!(nla.add(16).cast::<u32>().read_unaligned(), NS_NLA);
                assert_eq!(nla.add(20).cast::<BOOL>().read_unaligned(), TRUE);
                let id = nla.add(32).cast::<*const u8>().read_unaligned();
                assert_eq!(id, out.add(2 * header + 6 * scale));
                let id = if wide {
                    crate::strings::from_wide(id.cast())
                } else {
                    crate::strings::from_ansi(id)
                };
                assert_eq!(id, "Network Location Awareness");
                if header == 56 {
                    assert!(buf[41..57].iter().all(|&ch| ch == 0));
                    assert!(buf[97..113].iter().all(|&ch| ch == 0));
                }
                assert_eq!((buf[0], buf[required + 1]), (0xa5, 0xa5));

                let mut answer = null_mut();
                let hints = numeric(AF_INET);
                assert_eq!(
                    GetAddrInfoExA(
                        b"127.0.0.1\0".as_ptr(),
                        b"443\0".as_ptr(),
                        NS_DNS,
                        out.cast(),
                        (&hints as *const AddrInfoHints).cast(),
                        &mut answer,
                        null(),
                        null_mut(),
                        0,
                        null_mut()
                    ),
                    0
                );
                let row = answer.cast::<WinAddrInfoEx>().read_unaligned();
                assert_eq!(row.hints.ai_family, 2);
                assert_eq!(row.ai_addrlen, 16);
                assert_eq!(
                    row.ai_addr.add(2).cast::<[u8; 6]>().read_unaligned(),
                    [1, 187, 127, 0, 0, 1]
                );
                assert!(row.ai_blob.is_null() && row.ai_bloblen == 0 && row.ai_provider.is_null());
                assert!(row.ai_next.is_null());
                FreeAddrInfoEx(answer);
            }
        }
    }

    #[test]
    fn extended_lookup_rejects_invalid_inputs_and_honors_synchronous_deadline() {
        unsafe {
            let _session = Session::start();
            let name = crate::strings::to_wide_z("::1");
            let mut answer = 1usize as *mut c_void;
            let hints = numeric(AF_INET6);
            let hints = (&hints as *const AddrInfoHints).cast();
            assert_eq!(
                GetAddrInfoExW(
                    null(),
                    null(),
                    NS_DNS,
                    null(),
                    hints,
                    &mut answer,
                    null(),
                    null_mut(),
                    0,
                    null_mut()
                ),
                WSAHOST_NOT_FOUND as i32
            );
            assert!(answer.is_null());
            let invalid = [0u8; 16];
            assert_eq!(
                GetAddrInfoExW(
                    name.as_ptr(),
                    null(),
                    NS_DNS,
                    invalid.as_ptr().cast(),
                    hints,
                    &mut answer,
                    null(),
                    null_mut(),
                    0,
                    null_mut()
                ),
                WSATYPE_NOT_FOUND as i32
            );
            assert_eq!(GetAddrInfoExOverlappedResult(null_mut()), WSAEINVAL as i32);
            let mut t = WinTimeVal {
                tv_sec: 0,
                tv_usec: 1_000_000,
            };
            assert_eq!(
                GetAddrInfoExW(
                    name.as_ptr(),
                    null(),
                    NS_DNS,
                    null(),
                    hints,
                    &mut answer,
                    &t,
                    null_mut(),
                    0,
                    null_mut()
                ),
                WSAEINVAL as i32
            );
            t.tv_usec = 0;
            assert_eq!(
                GetAddrInfoExW(
                    name.as_ptr(),
                    null(),
                    NS_DNS,
                    null(),
                    hints,
                    &mut answer,
                    &t,
                    null_mut(),
                    0,
                    null_mut()
                ),
                WSAETIMEDOUT as i32
            );
            assert_eq!(
                GetAddrInfoExA(
                    b"::1\0".as_ptr(),
                    null(),
                    NS_DNS,
                    null(),
                    hints,
                    &mut answer,
                    &t,
                    null_mut(),
                    0,
                    null_mut()
                ),
                WSAEINVAL as i32
            );
            assert!(answer.is_null());
            t.tv_sec = 5;
            assert_eq!(
                GetAddrInfoExW(
                    name.as_ptr(),
                    null(),
                    0,
                    null(),
                    hints,
                    &mut answer,
                    &t,
                    null_mut(),
                    0,
                    null_mut()
                ),
                0
            );
            let row = answer.cast::<WinAddrInfoEx>().read_unaligned();
            assert_eq!(row.hints.ai_family, AF_INET6 as i32);
            assert_eq!(row.ai_addrlen, 28);
            assert_eq!(
                row.ai_addr.add(8).cast::<[u8; 16]>().read_unaligned(),
                Ipv6Addr::LOCALHOST.octets()
            );
            FreeAddrInfoExW(answer);
        }
    }

    #[test]
    fn overlapped_numeric_lookup_publishes_unaligned_result_then_signals() {
        unsafe {
            let _session = Session::start();
            let event = WSACreateEvent();
            let mut bytes = [0xa5u8; 34];
            let ov = bytes.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            std::ptr::addr_of_mut!((*ov).h_event).write_unaligned(event);
            let mut answer_storage = [0xadu8; 10];
            let answer = answer_storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut handle = null_mut();
            let mut name = crate::strings::to_wide_z("127.0.0.1");
            let mut hint_storage = [0u8; 17];
            let hints = hint_storage.as_mut_ptr().add(1).cast::<AddrInfoHints>();
            hints.write_unaligned(numeric(AF_INET));
            assert_eq!(
                GetAddrInfoExW(
                    name.as_ptr(),
                    null(),
                    NS_DNS,
                    null(),
                    hints.cast(),
                    answer,
                    null(),
                    ov,
                    1,
                    &mut handle
                ),
                WSAEINVAL as i32
            );
            assert!(answer.read_unaligned().is_null() && handle.is_null());
            let expired = WinTimeVal {
                tv_sec: 0,
                tv_usec: 0,
            };
            for timeout in [null(), &expired as *const WinTimeVal] {
                let timed = !timeout.is_null();
                assert_eq!(
                    GetAddrInfoExW(
                        name.as_ptr(),
                        null(),
                        NS_DNS,
                        null(),
                        hints.cast(),
                        answer,
                        timeout,
                        ov,
                        0,
                        &mut handle
                    ),
                    WSA_IO_PENDING as i32
                );
                // All input data must have been copied before returning pending.
                name[0] = b'?' as u16;
                hints.write_unaligned(numeric(AF_INET6));
                let wait = WSAWaitForMultipleEvents(1, &event, FALSE, 5000, FALSE);
                if wait != 0 {
                    GetAddrInfoExCancel(&mut handle);
                }
                assert_eq!(wait, 0);
                assert_eq!(
                    GetAddrInfoExOverlappedResult(ov),
                    if timed { WSAETIMEDOUT as i32 } else { 0 }
                );
                assert_eq!(
                    ov.cast::<u8>().add(16).cast::<usize>().read_unaligned(),
                    answer as usize
                );
                assert_eq!(std::ptr::addr_of!((*ov).h_event).read_unaligned(), event);
                assert_eq!(GetAddrInfoExCancel(&mut handle), WSA_INVALID_HANDLE as i32);
                let list = answer.read_unaligned();
                assert_eq!(list.is_null(), timed);
                FreeAddrInfoExW(list);
                name[0] = b'1' as u16;
                hints.write_unaligned(numeric(AF_INET));
                assert_eq!((bytes[0], bytes[33]), (0xa5, 0xa5));
                assert_eq!((answer_storage[0], answer_storage[9]), (0xad, 0xad));
            }
            WSACloseEvent(event);
        }
    }

    #[test]
    fn callback_observes_completed_status_and_result_slot() {
        #[repr(C)]
        struct Context {
            ov: OVERLAPPED,
            event: HANDLE,
            answer: *mut c_void,
            observed_status: u32,
            observed_result: usize,
        }
        unsafe extern "win64" fn complete(
            code: u64,
            _bytes: u64,
            address: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let ctx = address as *mut Context;
            let status = GetAddrInfoExOverlappedResult(ctx.cast());
            let result = ctx.cast::<u8>().add(16).cast::<usize>().read_unaligned();
            std::ptr::addr_of_mut!((*ctx).observed_status)
                .write_unaligned(code as u32 | status as u32);
            std::ptr::addr_of_mut!((*ctx).observed_result).write_unaligned(result);
            WSASetEvent(std::ptr::addr_of!((*ctx).event).read_unaligned());
            0
        }
        unsafe {
            let _session = Session::start();
            let mut ctx: Context = std::mem::zeroed();
            ctx.event = WSACreateEvent();
            ctx.observed_status = u32::MAX;
            let mut handle = null_mut();
            let hints = numeric(AF_INET);
            let name = crate::strings::to_wide_z("127.0.0.1");
            let event = ctx.event;
            let slot = std::ptr::addr_of_mut!(ctx.answer);
            assert_eq!(
                GetAddrInfoExW(
                    name.as_ptr(),
                    null(),
                    NS_DNS,
                    null(),
                    (&hints as *const AddrInfoHints).cast(),
                    slot,
                    null(),
                    &mut ctx.ov,
                    complete as *const () as usize,
                    &mut handle
                ),
                WSA_IO_PENDING as i32
            );
            let wait = WSAWaitForMultipleEvents(1, &event, FALSE, 5000, FALSE);
            if wait != 0 {
                GetAddrInfoExCancel(&mut handle);
            }
            assert_eq!(wait, 0);
            assert_eq!(ctx.observed_status, 0);
            assert_eq!(ctx.observed_result, slot as usize);
            assert!(!ctx.answer.is_null());
            FreeAddrInfoExW(ctx.answer);
            WSACloseEvent(event);
        }
    }

    #[test]
    fn cancellation_publishes_once_and_discards_late_answers() {
        unsafe {
            let _session = Session::start();
            let event = WSACreateEvent();
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.h_event = event;
            store_ov_internal(&mut ov, WSAEINPROGRESS as usize);
            let mut result: *mut WinAddrInfo = null_mut();
            let key = NEXT.fetch_add(1, Ordering::Relaxed);
            PENDING.lock().unwrap().insert(
                key,
                Completion {
                    ov: (&mut ov as *mut OVERLAPPED) as usize,
                    result: (&mut result as *mut *mut WinAddrInfo) as usize,
                    event: crate::handles::get_as(event),
                    callback: 0,
                    deadline: None,
                },
            );
            let mut handle = key as HANDLE;
            assert_eq!(
                GetAddrInfoExOverlappedResult(&mut ov),
                WSAEINPROGRESS as i32
            );
            assert_eq!(GetAddrInfoExCancel(&mut handle), 0);
            assert_eq!(WSAWaitForMultipleEvents(1, &event, FALSE, 0, FALSE), 0);
            assert_eq!(
                GetAddrInfoExOverlappedResult(&mut ov),
                WSA_E_CANCELLED as i32
            );
            assert!(result.is_null());
            assert_eq!(GetAddrInfoExCancel(&mut handle), WSA_INVALID_HANDLE as i32);
            assert_eq!(GetAddrInfoExCancel(null_mut()), WSA_INVALID_HANDLE as i32);
            WSAResetEvent(event);
            let late = build_win_addrinfo(
                Some("127.0.0.1".into()),
                None,
                Some(numeric(AF_INET)),
                true,
                true,
            );
            assert!(late.is_ok());
            assert!(!finish(key, late));
            assert!(result.is_null());
            assert_eq!(
                GetAddrInfoExOverlappedResult(&mut ov),
                WSA_E_CANCELLED as i32
            );
            assert_eq!(WSAWaitForMultipleEvents(1, &event, FALSE, 0, FALSE), 0x102);
            WSACloseEvent(event);
        }
    }
}
