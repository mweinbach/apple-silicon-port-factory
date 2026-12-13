//! Legacy blocking hook registration and ABI follow Wine 12.0-rc2
//! dlls/ws2_32/{socket.c,ws2_32.spec}, include/{winsock,winsock2}.h.
//! Copyright (C) 1993-1997 John Brezak, Erik Bos, Alex Korobka,
//! 2001 Stefan Leichter, 2004 Hans Leidekker, 2005 Marcus Meissner,
//! 2006-2008 Kai Blin. LGPL-2.1-or-later.
//!
//! The host descriptors are nonblocking. A thread which installs a hook
//! can therefore service its message loop and cancel a synchronous wait.
//! Leave ordinary Winsock 2 and asynchronous I/O on their existing paths.
use super::*;
use std::cell::Cell;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

const WSAEINPROGRESS: u32 = 10036;

static GENERATION: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static HOOK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    // None means idle. Some(true) means the thread requested cancellation.
    static ACTIVE: Cell<Option<bool>> = const { Cell::new(None) };
}

pub(super) fn cleanup() {
    // Invalidate callbacks on every thread, including sleeping callers.
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

pub(super) fn active() -> bool {
    ACTIVE.get().is_some()
}

pub(super) fn cancel() -> i32 {
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return err(WSANOTINITIALISED, SOCKET_ERROR);
    }
    if !active() {
        return err(WSAEINVAL, SOCKET_ERROR);
    }
    ACTIVE.set(Some(true));
    0
}

// Winsock 1 callers can chain to the previous hook. Process one message
// per invocation, preserving WM_QUIT for the application's main loop.
unsafe extern "win64" fn default_hook() -> BOOL {
    use crate::user32::{message, wm, MSG};
    let mut msg = MSG::default();
    if message::PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, message::PM_REMOVE) == FALSE {
        return FALSE;
    }
    if msg.message == wm::QUIT {
        message::PostQuitMessage(msg.wparam as i32);
        return FALSE;
    }
    message::TranslateMessage(&msg);
    message::DispatchMessageW(&msg);
    TRUE
}

pub(super) fn replace(next: Option<usize>) -> Result<usize, u32> {
    let generation = GENERATION.load(Ordering::Acquire);
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return Err(WSANOTINITIALISED);
    }
    if active() {
        return Err(WSAEINPROGRESS);
    }
    if next == Some(0) {
        return Err(WSAEINVAL);
    }
    let (old_generation, previous) = HOOK.replace((generation, next.unwrap_or_default()));
    if old_generation == generation && previous != 0 {
        return Ok(previous);
    }
    let default = default_hook as *const () as usize;
    if next.is_some() {
        crate::register_native_va(default as u64, default);
    }
    Ok(default)
}

struct Wait;

impl Drop for Wait {
    fn drop(&mut self) {
        ACTIVE.set(None);
    }
}

/// Give readiness precedence over entering a callback. A callback may
/// cancel, close a socket, or tear down Winsock. Never hold SOCKETS across
/// guest dispatch, and validate descriptor identity again before polling.
unsafe fn poll(
    descriptors: &mut [libc::pollfd],
    deadline: Option<Instant>,
    valid: impl Fn() -> bool,
) -> Result<i32, u32> {
    if active() {
        return Err(WSAEINPROGRESS);
    }
    let (generation, hook) = HOOK.get();
    ACTIVE.set(Some(false));
    let _wait = Wait;
    let mut delay = 0;
    loop {
        if generation != GENERATION.load(Ordering::Acquire) || ACTIVE.get() == Some(true) {
            return Err(WSAEINTR);
        }
        if !valid() {
            return Err(WSAENOTSOCK);
        }
        let n = libc::poll(
            descriptors.as_mut_ptr(),
            descriptors.len() as libc::nfds_t,
            delay,
        );
        if n > 0 {
            return Ok(n);
        }
        if n < 0 {
            let code = last_errno_wsa();
            if code != WSAEINTR {
                return Err(code);
            }
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Ok(0);
        }
        if generation != GENERATION.load(Ordering::Acquire) {
            return Err(WSAEINTR);
        }
        let saved = crate::teb::last_error();
        let work = crate::call_guest8(hook, 0, 0, 0, 0, 0, 0, 0, 0) as BOOL;
        crate::teb::set_last_error(saved);
        if ACTIVE.get() == Some(true) {
            return Err(WSAEINTR);
        }
        // A hook returning TRUE made progress, so let it run again soon.
        // Bound both idle CPU use and the interval between cancel checks.
        delay = if work == FALSE { 10 } else { 1 };
        if let Some(end) = deadline {
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(0);
            }
            delay = remaining.as_millis().clamp(1, delay as u128) as i32;
        }
    }
}

fn installed() -> bool {
    let (generation, hook) = HOOK.get();
    hook != 0 && generation == GENERATION.load(Ordering::Acquire)
}

pub(super) unsafe fn wait_until(
    socket: usize,
    fd: i32,
    events: i16,
    deadline: Option<Instant>,
) -> Result<(), u32> {
    if !installed() {
        return wait_socket_ready_until(fd, events, deadline).map_err(errno_to_wsa);
    }
    let descriptor = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    match poll(&mut [descriptor], deadline, || {
        lookup_fd(socket) == Some(fd)
    })? {
        0 => Err(WSAETIMEDOUT),
        _ => Ok(()),
    }
}

pub(super) unsafe fn wait(
    socket: usize,
    fd: i32,
    events: i16,
    option: Option<i32>,
) -> Result<(), u32> {
    let deadline = option
        .and_then(|opt| socket_timeout_duration(fd, opt))
        .map(|duration| Instant::now() + duration);
    wait_until(socket, fd, events, deadline)
}

pub(super) unsafe fn select(
    descriptors: &mut [libc::pollfd],
    timeout: i32,
    sets: [&[(usize, i32)]; 3],
) -> Result<(), u32> {
    if timeout == 0 || !installed() {
        if libc::poll(
            descriptors.as_mut_ptr(),
            descriptors.len() as libc::nfds_t,
            timeout,
        ) < 0
        {
            return Err(last_errno_wsa());
        }
        return Ok(());
    }
    let deadline = (timeout > 0).then(|| Instant::now() + Duration::from_millis(timeout as u64));
    poll(descriptors, deadline, || {
        let sockets = SOCKETS.lock().unwrap();
        sets.iter()
            .flat_map(|set| set.iter())
            .all(|(s, fd)| sockets.get(s).is_some_and(|m| m.fd == *fd))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    thread_local! {
        static OBSERVED: Cell<(i32, i32, i32)> = const { Cell::new((0, 0, 0)) };
    }

    unsafe extern "win64" fn cancel_hook(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let active = WSAIsBlocking();
        let nested = WSAUnhookBlockingHook();
        let cancelled = WSACancelBlockingCall();
        OBSERVED.set((active, nested, cancelled));
        0
    }

    #[test]
    fn variable_fd_sets_preserve_alignment_and_deduplicate_results() {
        unsafe {
            let mut data = [0xa5u8; 8 + 65 * 8 + 2];
            let set = data.as_mut_ptr().add(1);
            let count = set.cast::<u32>();
            let array = set.add(8).cast::<usize>();
            count.write_unaligned(65);
            for i in 0..65 {
                array.add(i).write_unaligned(0x1000 + i);
            }
            WSASetLastError(0x4321);
            assert_eq!(__WSAFDIsSet(0x1040, set), 1);
            assert_eq!(__WSAFDIsSet(0x1041, set), 0);
            assert_eq!(__WSAFDIsSet(0x1040, 1usize as *const u8), 0);
            assert_eq!(WSAGetLastError(), 0x4321);
            count.write_unaligned(u32::MAX);
            assert_eq!(__WSAFDIsSet(0x1000, set), 0);
            let timeout = WinTimeVal {
                tv_sec: 0,
                tv_usec: 0,
            };
            assert_eq!(
                super::super::select(0, set, null_mut(), null_mut(), &timeout),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            let socket = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_ne!(socket, INVALID_SOCKET);
            count.write_unaligned(65);
            for i in 0..65 {
                array.add(i).write_unaligned(socket);
            }
            assert_eq!(
                super::super::select(0, set, null_mut(), null_mut(), 1usize as *const WinTimeVal),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(count.read_unaligned(), 65);
            assert_eq!(
                super::super::select(0, null_mut(), set, null_mut(), &timeout),
                1
            );
            assert_eq!(WSAGetLastError(), 0);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(array.read_unaligned(), socket);
            assert_eq!(&data[5..9], &[0xa5; 4]);
            assert_eq!((data[0], data[data.len() - 1]), (0xa5, 0xa5));
            assert_eq!(closesocket(socket), 0);
        }
    }

    #[test]
    fn unaligned_poll_updates_only_revents_and_skips_negative_handles() {
        unsafe {
            let socket = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_ne!(socket, INVALID_SOCKET);
            let mut data = [0xa5u8; 34];
            let array = data.as_mut_ptr().add(1).cast::<WinPollFd>();
            assert_eq!(std::mem::size_of::<WinPollFd>(), 16);
            for (i, (h, events)) in [(usize::MAX - 1, -1i16), (socket, 0x10)]
                .into_iter()
                .enumerate()
            {
                std::ptr::addr_of_mut!((*array.add(i)).fd).write_unaligned(h);
                std::ptr::addr_of_mut!((*array.add(i)).events).write_unaligned(events);
            }
            let mut expected = data;
            assert_eq!(WSAPoll(array, u32::MAX, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(data, expected);
            assert_eq!(WSAPoll(array, 2, 0), 1);
            expected[11..13].copy_from_slice(&4i16.to_ne_bytes());
            expected[27..29].copy_from_slice(&0x10i16.to_ne_bytes());
            assert_eq!(data, expected);
            assert_eq!(closesocket(socket), 0);
        }
    }

    #[test]
    fn legacy_winsock_hook_exchange_is_thread_local_and_cancel_interrupts_select() {
        unsafe {
            let _: unsafe extern "win64" fn(usize) -> usize = WSASetBlockingHook;
            let _: unsafe extern "win64" fn() -> i32 = WSAUnhookBlockingHook;
            let _: unsafe extern "win64" fn() -> i32 = WSACancelBlockingCall;
            let _: unsafe extern "win64" fn() -> BOOL = WSAIsBlocking;
            for entry in [
                (109, "WSASetBlockingHook"),
                (110, "WSAUnhookBlockingHook"),
                (113, "WSACancelBlockingCall"),
                (114, "WSAIsBlocking"),
            ] {
                assert!(ORDINALS.contains(&entry));
            }
            assert_eq!(WSAIsBlocking(), FALSE);
            assert_eq!(WSAStartup(0x0101, [0u8; 408].as_mut_ptr()), 0);
            assert_eq!(WSACancelBlockingCall(), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(WSASetBlockingHook(0), 0);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            let hook = cancel_hook as *const () as usize;
            let previous = WSASetBlockingHook(hook);
            assert_eq!(previous, default_hook as *const () as usize);
            assert_eq!(WSASetBlockingHook(hook), hook);
            std::thread::spawn(move || {
                assert_eq!(WSASetBlockingHook(hook), previous);
                assert_eq!(WSAUnhookBlockingHook(), 0);
                assert_eq!(WSAIsBlocking(), FALSE);
            })
            .join()
            .unwrap();

            // An unbound UDP socket has no readable data. Never bind or send.
            let s = socket(AF_INET as i32, libc::SOCK_DGRAM, libc::IPPROTO_UDP);
            assert_ne!(s, INVALID_SOCKET);
            let mut bytes = [0xa5u8; 18];
            let set = bytes.as_mut_ptr().add(1);
            write_fd_set(set, &[s]);
            let original = bytes;
            let immediate = WinTimeVal {
                tv_sec: 0,
                tv_usec: 0,
            };
            assert_eq!(
                super::super::select(0, set, null_mut(), null_mut(), &immediate),
                0
            );
            assert_eq!(OBSERVED.get(), (0, 0, 0));
            write_fd_set(set, &[s]);
            let bounded = WinTimeVal {
                tv_sec: 0,
                tv_usec: 250_000,
            };
            assert_eq!(
                super::super::select(0, set, null_mut(), null_mut(), &bounded),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEINTR as i32);
            assert_eq!(OBSERVED.get(), (TRUE, SOCKET_ERROR, 0));
            assert_eq!(bytes, original);
            assert_eq!(WSAIsBlocking(), FALSE);
            assert_eq!(WSAUnhookBlockingHook(), 0);
            assert_eq!(WSASetBlockingHook(hook), previous);
            assert_eq!(WSAUnhookBlockingHook(), 0);
            assert_eq!(closesocket(s), 0);
            assert_eq!(WSACleanup(), 0);
        }
    }
}
