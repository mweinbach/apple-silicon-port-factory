//! Matching an NSI TCP row to a live Winsock endpoint. Do not accept
//! host FDs or resolve connections outside this process's SOCKETS table.
//! Window measurements come from Darwin TCP_CONNECTION_INFO. Only the
//! peer's advertised receive window is observed, never payload bytes.

use super::*;
use crate::misc::nsi::{endpoints::tcp_key, NsiTcpConnKey};
use std::mem::{offset_of, size_of};
use std::os::fd::AsRawFd;

const ERROR_BUSY: u32 = 170;

fn locate(sockets: &HashMap<usize, SocketMeta>, wanted: &NsiTcpConnKey) -> Result<usize, u32> {
    let family = match u16::from_ne_bytes([wanted.local[0], wanted.local[1]]) {
        AF_INET => libc::AF_INET,
        AF_INET6 => libc::AF_INET6,
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    for (&handle, meta) in sockets {
        if meta.family != family
            || meta.sock_type != libc::SOCK_STREAM
            || !matches!(meta.protocol, 0 | libc::IPPROTO_TCP)
        {
            continue;
        }
        let fd = unsafe { BorrowedFd::borrow_raw(meta.fd) };
        let Ok(key) = tcp_key(&fd, family) else {
            continue;
        };
        if key.local == wanted.local && key.remote == wanted.remote && key.remote[2..4] != [0, 0] {
            return Ok(handle);
        }
    }
    Err(err::ERROR_NOT_FOUND)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::misc) struct Window {
    current: u32,
    maximum: u32,
    minimum: u32,
    scale: u8,
}

impl Window {
    fn sample(previous: Option<Self>, current: u32, scale: u8) -> Self {
        Self {
            current,
            maximum: previous.map_or(current, |w| current.max(w.maximum)),
            minimum: previous.map_or(current, |w| current.min(w.minimum)),
            scale,
        }
    }

    // Win64 TCP_ESTATS_OBS_REC_ROD_v0 ends with one UCHAR and padding.
    pub(in crate::misc) fn encode(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&self.current.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.maximum.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.minimum.to_le_bytes());
        bytes[12] = self.scale;
        bytes
    }
}

fn sample(meta: &SocketMeta, previous: Option<Window>) -> Result<Window, u32> {
    let mut info = unsafe { std::mem::zeroed::<libc::tcp_connection_info>() };
    let mut size = size_of::<libc::tcp_connection_info>() as libc::socklen_t;
    let fd = unsafe { BorrowedFd::borrow_raw(meta.fd) };
    if unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_CONNECTION_INFO,
            std::ptr::addr_of_mut!(info).cast(),
            &mut size,
        )
    } != 0
    {
        return Err(errno_to_win32(last_errno()));
    }
    if (size as usize) < offset_of!(libc::tcp_connection_info, tcpi_snd_wnd) + size_of::<u32>() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    const TCPCI_OPT_WSCALE: u32 = 4;
    let scale = if info.tcpi_options & TCPCI_OPT_WSCALE != 0 {
        info.tcpi_snd_wscale
    } else {
        0xff
    };
    Ok(Window::sample(previous, info.tcpi_snd_wnd, scale))
}

pub(in crate::misc) fn observed_window(
    key: &NsiTcpConnKey,
    enable: Option<bool>,
) -> Result<Option<Window>, u32> {
    let sockets = SOCKETS.lock().unwrap();
    let handle = locate(&sockets, key)?;
    let meta = &sockets[&handle];
    let slot = &meta.shared.remote_window;
    let state = if enable == Some(true) {
        slot.get_or_init(Default::default)
    } else if let Some(state) = slot.get() {
        state
    } else {
        return Ok(None);
    };
    let mut active = state.lock().unwrap();
    match enable {
        Some(false) => *active = None,
        None if active.is_none() => return Ok(None),
        _ => *active = Some(sample(meta, *active)?),
    }
    Ok(*active)
}

pub(super) fn sample_after_io(handle: usize, meta: &SocketMeta) {
    let Some(state) = meta.shared.remote_window.get() else {
        return;
    };
    let sockets = SOCKETS.lock().unwrap();
    let Some(live) = sockets.get(&handle) else {
        return;
    };
    if !Arc::ptr_eq(&meta.shared, &live.shared) {
        return;
    }
    let mut active = state.lock().unwrap();
    if active.is_some() {
        if let Ok(new) = sample(live, *active) {
            *active = Some(new);
        }
    }
}

// SetTcpEntry DELETE_TCB is abortive, whereas DisconnectEx normally
// calls shutdown. Only detach an idle, unshared IPv4 loopback socket when
// its opposite endpoint is also in this same guest's descriptor table.
// Preserve the guest SOCKET so closesocket and handle cleanup remain valid.
pub(in crate::misc) fn abort_loopback(key: &NsiTcpConnKey) -> Result<(), u32> {
    let local = Ipv4Addr::LOCALHOST.octets();
    if key.local[..2] != AF_INET.to_ne_bytes()
        || key.remote[..2] != AF_INET.to_ne_bytes()
        || key.local[4..8] != local
        || key.remote[4..8] != local
        || key.local == key.remote
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut sockets = SOCKETS.lock().unwrap();
    let handle = locate(&sockets, key)?;
    let reverse = NsiTcpConnKey {
        local: key.remote,
        remote: key.local,
    };
    locate(&sockets, &reverse).map_err(|_| err::ERROR_NOT_SUPPORTED)?;
    let meta = sockets.get_mut(&handle).ok_or(err::ERROR_NOT_FOUND)?;
    // Duplicates (including outstanding WSADuplicateSocket reservations)
    // share this object. Never reset only one view of a duplicated stream.
    if Arc::strong_count(&meta.shared) != 1 || meta.connecting {
        return Err(ERROR_BUSY);
    }
    let io = ASYNC_IO.inner.try_lock().map_err(|_| ERROR_BUSY)?;
    if io
        .ops
        .iter()
        .any(|op| op.socket_handle == handle || op.secondary_socket == Some(handle))
    {
        return Err(ERROR_BUSY);
    }
    unsafe {
        let previous =
            socket_options::native_get::<libc::linger>(meta.fd, libc::SOL_SOCKET, libc::SO_LINGER)
                .map_err(|_| err::ERROR_NOT_SUPPORTED)?;
        let abortive = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        socket_options::native_set(meta.fd, libc::SOL_SOCKET, libc::SO_LINGER, &abortive)
            .map_err(|_| err::ERROR_NOT_SUPPORTED)?;
        if let Err(code) = reuse_endpoint(meta) {
            if let Err(restore) =
                socket_options::native_set(meta.fd, libc::SOL_SOCKET, libc::SO_LINGER, &previous)
            {
                log::warn!("ws2_32: restoring socket linger state failed ({restore})");
            }
            return Err(if matches!(code, WSAENOBUFS | WSAEMFILE) {
                err::ERROR_NOT_ENOUGH_MEMORY
            } else {
                err::ERROR_GEN_FAILURE
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_window_samples_retain_extrema_and_scale() {
        let start = Window::sample(None, 30, 2);
        let lower = Window::sample(Some(start), 0, 2);
        let peak = Window::sample(Some(lower), 48, 2);
        let latest = Window::sample(Some(peak), 20, 2);
        assert_eq!(
            latest.encode(),
            [20, 0, 0, 0, 48, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0]
        );
        assert_eq!(Window::sample(None, 8, 0xff).encode()[12], 0xff);
    }

    #[test]
    fn abort_does_not_accept_unowned_endpoints() {
        let mut row = NsiTcpConnKey {
            local: [0; 28],
            remote: [0; 28],
        };
        row.local[0] = 2;
        row.remote[0] = 2;
        row.local[3] = 1;
        row.remote[3] = 2;
        assert_eq!(abort_loopback(&row), Err(err::ERROR_NOT_SUPPORTED));
        row.local[4..8].copy_from_slice(&Ipv4Addr::LOCALHOST.octets());
        row.remote[4..8].copy_from_slice(&Ipv4Addr::LOCALHOST.octets());
        assert_eq!(abort_loopback(&row), Err(err::ERROR_NOT_FOUND));
    }

    #[test]
    fn abort_releases_only_a_single_guest_loopback_flow_and_keeps_the_handle() {
        unsafe {
            let mut data = [0u8; 408];
            assert_eq!(WSAStartup(0x0202, data.as_mut_ptr()), 0);
            let listener = socket(2, libc::SOCK_STREAM, 0);
            let client = socket(2, libc::SOCK_STREAM, 0);
            let mut local = [0u8; 16];
            local[0] = 2;
            local[4..8].copy_from_slice(&Ipv4Addr::LOCALHOST.octets());
            assert_eq!(bind(listener, local.as_ptr(), 16), 0);
            assert_eq!(listen(listener, 1), 0);
            assert_eq!(getsockname(listener, local.as_mut_ptr(), &mut 16), 0);
            assert_eq!(connect(client, local.as_ptr(), 16), 0);
            let peer = accept(listener, std::ptr::null_mut(), std::ptr::null_mut());
            assert_ne!(peer, INVALID_SOCKET);
            let meta = lookup_meta(client).unwrap();
            let key = tcp_key(&BorrowedFd::borrow_raw(meta.fd), libc::AF_INET).unwrap();
            assert_eq!(abort_loopback(&key), Err(ERROR_BUSY));
            drop(meta);
            assert_eq!(abort_loopback(&key), Ok(()));
            assert_eq!(abort_loopback(&key), Err(err::ERROR_NOT_FOUND));
            assert!(!lookup_meta(client).unwrap().connected());
            assert!(lookup_meta(listener).unwrap().listening());
            assert_eq!(closesocket(peer), 0);
            assert_eq!(closesocket(client), 0);
            assert_eq!(closesocket(listener), 0);
            assert_eq!(WSACleanup(), 0);
        }
    }
}
