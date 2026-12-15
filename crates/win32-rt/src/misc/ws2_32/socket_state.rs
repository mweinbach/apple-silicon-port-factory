//! Win64 SO_BSP_STATE layout, SO_ACCEPTCONN and SO_CONNECT_TIME follow
//! Wine 12.0-rc2 include/{ws2def,winsock2,mswsock}.h, server/sock.c and
//! dlls/ws2_32/{socket,tests/sock}.c. Copyright (C) 1993-1997 John Brezak,
//! Erik Bos, Alex Korobka, 1999 Marcus Meissner, Ove Kåven, 2001 Stefan
//! Leichter, 2002 Martin Wilck, 2004 Hans Leidekker, 2005 Thomas Kho,
//! 2006-2008 Kai Blin, 2008 Jeff Zaroyko and 2017 Dmitry Timoshkov.
//! LGPL-2.1-or-later.
use super::*;
use crate::misc::mswsock::{
    storage::{read, writable},
    CsAddrInfo, SocketAddress,
};
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, null_mut};
use std::time::Instant;

pub(super) const ACCEPTCONN: i32 = 2;
pub(super) const BSP_STATE: i32 = 0x1009;
pub(super) const CONNECT_TIME: i32 = 0x700c;
pub(super) const OPENTYPE: i32 = 0x7008;

// Wine 12.0-rc2 socket.c uses per-thread storage. SO_OPENTYPE is allowed
// with INVALID_SOCKET and applies to subsequent socket() calls, whereas
// WSASocket chooses the mode explicitly using WSA_FLAG_OVERLAPPED.
thread_local! {
    static OPEN_TYPE: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

pub(super) fn default_overlapped() -> bool {
    OPEN_TYPE.get() == 0
}

pub(super) unsafe fn get_open_type(out: *mut u8, len: *mut i32) -> Result<(), u32> {
    writable(len, 1)?;
    // Wine tests/sock.c:test_optsize covers -1 as well. The comparison
    // is unsigned for SO_OPENTYPE, but only four bytes are ever accessed.
    if (len.read_unaligned() as u32) < 4 {
        return Err(WSAEFAULT);
    }
    writable(out, 4)?;
    out.cast::<i32>().write_unaligned(OPEN_TYPE.get());
    len.write_unaligned(4);
    Ok(())
}

pub(super) unsafe fn set_open_type(value: *const u8, len: i32) -> Result<(), u32> {
    if (len as u32) < 4 {
        return Err(WSAEFAULT);
    }
    OPEN_TYPE.set(read(value.cast())?);
    Ok(())
}

/// Wine tests/sock.c:test_nonblocking_async_recv exercises this special
/// case. A synchronous socket passed an OVERLAPPED still fills its status
/// and transfer count, but waits for completion before returning.
pub(super) unsafe fn pending(
    s: usize,
    ov: *mut OVERLAPPED,
    count: *mut u32,
    flags: *mut u32,
) -> i32 {
    match lookup_meta(s) {
        None => err(WSAENOTSOCK, SOCKET_ERROR),
        Some(meta) if meta.overlapped => err(WSA_IO_PENDING, SOCKET_ERROR),
        Some(_) => {
            if WSAGetOverlappedResult(s, ov, count, TRUE, flags) == FALSE {
                SOCKET_ERROR
            } else {
                err(0, 0)
            }
        }
    }
}

const _: () = {
    assert!(size_of::<CsAddrInfo>() == 40);
    assert!(size_of::<SocketAddress>() == 16);
    assert!(offset_of!(CsAddrInfo, i_socket_type) == 32);
    assert!(offset_of!(CsAddrInfo, i_protocol) == 36);
};

/// All descriptors duplicated from a socket refer to the same endpoint.
#[derive(Default)]
pub(super) struct Shared {
    pub(super) binding: bind_options::Policy,
    pub(super) deferred: conditional::Deferred,
    pub(super) udp: udp::Policy,
    pub(super) incoming: Mutex<socket_options::Incoming>,
    pub(super) remote_window: OnceLock<Mutex<Option<tcp_stats::Window>>>,
    igmp_groups: IgmpMemberships,
    listening: std::sync::atomic::AtomicBool,
    connected_at: Mutex<Option<Instant>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Membership {
    interface: [u8; 4],
    group: [u8; 4],
}

#[derive(Default)]
struct IgmpMemberships(OnceLock<Mutex<Vec<Membership>>>);

impl Drop for IgmpMemberships {
    fn drop(&mut self) {
        self.release();
    }
}

struct GroupEntry {
    count: usize,
    joined: u64,
}

/// Process-wide IGMP group lifetimes for guest sockets.
/// First-join ordering is tracked per interface (and for wildcard joins) so
/// closing or dropping the earliest of multiple owners preserves bucket order
/// until the last owner on that interface leaves.
#[derive(Default)]
struct IgmpTable {
    next_seq: u64,
    wildcard: HashMap<[u8; 4], GroupEntry>,
    specific: HashMap<([u8; 4], [u8; 4]), GroupEntry>,
}

static IGMP_TABLE: LazyLock<Mutex<IgmpTable>> = LazyLock::new(|| Mutex::new(IgmpTable::default()));

fn tracked_in_igmp_table(interface: [u8; 4], group: [u8; 4]) -> bool {
    interface[0] != 127 && group != [224, 0, 0, 1]
}

impl IgmpTable {
    fn alloc_seq(&mut self) -> u64 {
        self.next_seq = self
            .next_seq
            .checked_add(1)
            .expect("ws2_32: IGMP join sequence overflow");
        self.next_seq
    }

    fn add(&mut self, interface: [u8; 4], group: [u8; 4]) {
        if interface == [0; 4] {
            if let Some(entry) = self.wildcard.get_mut(&group) {
                entry.count += 1;
            } else {
                let joined = self.alloc_seq();
                self.wildcard.insert(group, GroupEntry { count: 1, joined });
            }
            return;
        }
        if let Some(entry) = self.specific.get_mut(&(interface, group)) {
            entry.count += 1;
        } else {
            // If a wildcard join already activated this group, inherit its
            // first-join order on this interface so dropping the wildcard
            // later preserves bucket order.
            let joined = match self.wildcard.get(&group) {
                Some(entry) => entry.joined,
                None => self.alloc_seq(),
            };
            self.specific
                .insert((interface, group), GroupEntry { count: 1, joined });
        }
    }

    fn remove(&mut self, interface: [u8; 4], group: [u8; 4]) {
        if interface == [0; 4] {
            let remove_wildcard = match self.wildcard.get_mut(&group) {
                Some(entry) if entry.count > 1 => {
                    entry.count -= 1;
                    false
                }
                Some(_) => true,
                None => false,
            };
            if remove_wildcard {
                self.wildcard.remove(&group);
                self.specific
                    .retain(|&(_, g), entry| !(g == group && entry.count == 0));
            }
            return;
        }
        let drop_entry = match self.specific.get_mut(&(interface, group)) {
            Some(entry) if entry.count > 1 => {
                entry.count -= 1;
                false
            }
            Some(entry) => {
                entry.count = 0;
                // Keep a zero-count specific record while a wildcard owner
                // still keeps this group continuously alive on `interface`.
                !self.wildcard.contains_key(&group)
            }
            None => false,
        };
        if drop_entry {
            self.specific.remove(&(interface, group));
        }
    }

    fn collect(&self, interface: [u8; 4]) -> Vec<[u8; 4]> {
        let mut groups = std::collections::BTreeMap::from([([224, 0, 0, 1], 0u64)]);
        if interface[0] == 127 || interface == [0; 4] {
            return groups.into_keys().collect();
        }
        for (&group, entry) in &self.wildcard {
            groups
                .entry(group)
                .and_modify(|order| *order = (*order).min(entry.joined))
                .or_insert(entry.joined);
        }
        for (&(iface, group), entry) in &self.specific {
            if iface == interface {
                groups
                    .entry(group)
                    .and_modify(|order| *order = (*order).min(entry.joined))
                    .or_insert(entry.joined);
            }
        }
        // GetIgmpList (66c3e): 32 buckets, new entries at the head.
        let mut ordered: Vec<_> = groups.into_iter().collect();
        ordered.sort_unstable_by_key(|(group, joined)| (group[3] & 31, std::cmp::Reverse(*joined)));
        ordered.into_iter().map(|(group, _)| group).collect()
    }
}

pub(super) fn collect_igmp_groups(interface: [u8; 4]) -> Vec<[u8; 4]> {
    IGMP_TABLE.lock().unwrap().collect(interface)
}

impl IgmpMemberships {
    fn has_any(&self) -> bool {
        self.0
            .get()
            .is_some_and(|slot| !slot.lock().unwrap().is_empty())
    }

    fn release(&self) {
        let Some(slot) = self.0.get() else {
            return;
        };
        let mut groups = slot.lock().unwrap();
        if groups.is_empty() {
            return;
        }
        let mut table = IGMP_TABLE.lock().unwrap();
        for m in groups.drain(..) {
            if tracked_in_igmp_table(m.interface, m.group) {
                table.remove(m.interface, m.group);
            }
        }
    }
}

impl Shared {
    pub(super) fn accepted(parent: &SocketMeta) -> Self {
        Self {
            binding: parent.shared.binding.inherited(),
            deferred: Default::default(),
            udp: Default::default(),
            incoming: Default::default(),
            remote_window: Default::default(),
            igmp_groups: Default::default(),
            connected_at: Mutex::new(Some(Instant::now())),
            listening: Default::default(),
        }
    }

    pub(super) fn record_igmp_add(&self, mreq: libc::ip_mreq) {
        let group = mreq.imr_multiaddr.s_addr.to_ne_bytes();
        if !Ipv4Addr::from(group).is_multicast() {
            return;
        }
        let iface = mreq.imr_interface.s_addr.to_ne_bytes();
        let mut groups = self
            .igmp_groups
            .0
            .get_or_init(Default::default)
            .lock()
            .unwrap();
        if !groups.iter().any(|m| m.interface == iface && m.group == group) {
            groups.push(Membership {
                interface: iface,
                group,
            });
            if tracked_in_igmp_table(iface, group) {
                IGMP_TABLE.lock().unwrap().add(iface, group);
            }
        }
    }

    pub(super) fn record_igmp_drop(&self, mreq: libc::ip_mreq) {
        let Some(slot) = self.igmp_groups.0.get() else {
            return;
        };
        let group = mreq.imr_multiaddr.s_addr.to_ne_bytes();
        let iface = mreq.imr_interface.s_addr.to_ne_bytes();
        let mut groups = slot.lock().unwrap();
        let pos = groups
            .iter()
            .position(|m| m.group == group && m.interface == iface)
            .or_else(|| {
                if iface == [0; 4] {
                    groups.iter().position(|m| m.group == group)
                } else if iface[0] == 127 {
                    groups
                        .iter()
                        .position(|m| m.group == group && m.interface[0] == 127)
                        .or_else(|| {
                            groups
                                .iter()
                                .position(|m| m.group == group && m.interface == [0; 4])
                        })
                } else {
                    groups
                        .iter()
                        .position(|m| m.group == group && m.interface == [0; 4])
                }
            });
        if let Some(pos) = pos {
            let removed = groups.remove(pos);
            if tracked_in_igmp_table(removed.interface, removed.group) {
                IGMP_TABLE
                    .lock()
                    .unwrap()
                    .remove(removed.interface, removed.group);
            }
        }
    }

    pub(super) fn has_igmp_memberships(&self) -> bool {
        self.igmp_groups.has_any()
    }

    pub(super) fn release_igmp_memberships(&self) {
        self.igmp_groups.release();
    }

    fn elapsed(&self, kind: i32, now: Instant) -> u32 {
        if kind != libc::SOCK_STREAM {
            return u32::MAX;
        }
        let start = *self.connected_at.lock().unwrap();
        start.map_or(u32::MAX, |t| {
            now.saturating_duration_since(t).as_secs() as u32
        })
    }
}

impl SocketMeta {
    pub(super) fn listening(&self) -> bool {
        self.shared.listening.load(Ordering::Acquire)
    }

    pub(super) fn mark_listening(&self) {
        self.shared.listening.store(true, Ordering::Release);
    }

    pub(super) fn connected(&self) -> bool {
        self.shared.connected_at.lock().unwrap().is_some()
    }

    pub(super) fn set_connected(&self, connected: bool) {
        let mut start = self.shared.connected_at.lock().unwrap();
        if connected {
            // SO_UPDATE_CONNECT_CONTEXT and repeated readiness queries
            // must not move the start of an established connection.
            start.get_or_insert_with(Instant::now);
        } else {
            *start = None;
        }
    }
}

unsafe fn endpoint(fd: i32, peer: bool) -> Result<(libc::sockaddr_storage, libc::socklen_t), u32> {
    let mut address: libc::sockaddr_storage = std::mem::zeroed();
    let mut len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let ptr = std::ptr::from_mut(&mut address).cast();
    let rc = if peer {
        libc::getpeername(fd, ptr, &mut len)
    } else {
        libc::getsockname(fd, ptr, &mut len)
    };
    if rc != 0 {
        return Err(last_errno_wsa());
    }
    if len < 4 {
        return Err(WSAEFAULT);
    }
    // Darwin reports a wildcard address with port zero for unbound INET
    // sockets. Winsock reports a NULL SOCKET_ADDRESS in this case.
    if !peer
        && std::ptr::from_ref(&address)
            .cast::<u16>()
            .add(1)
            .read_unaligned()
            == 0
    {
        return Err(WSAEINVAL);
    }
    Ok((address, len))
}

pub(super) unsafe fn get_name(
    s: usize,
    name: *mut u8,
    len: *mut i32,
    peer: bool,
) -> Result<(), u32> {
    // For getsockname a null name is rejected first. For getpeername
    // invalid handles and disconnected sockets take precedence over
    // invalid outputs (Wine 12.0-rc2 tests/sock.c:test_getpeername).
    if !peer && name.is_null() {
        return Err(WSAEFAULT);
    }
    let (address, size) = {
        let sockets = SOCKETS.lock().unwrap();
        let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
        endpoint(meta.fd, peer)?
    };
    posix_to_win_sockaddr(std::ptr::from_ref(&address).cast(), size, name, len)
}

unsafe fn write_endpoint(
    slot: *mut SocketAddress,
    dst: *mut u8,
    size: i32,
    native: Option<(libc::sockaddr_storage, libc::socklen_t)>,
) -> Result<(), u32> {
    let (ptr, length) = if let Some((sa, len)) = native {
        let mut available = size;
        posix_to_win_sockaddr(std::ptr::from_ref(&sa).cast(), len, dst, &mut available)?;
        (dst, available)
    } else {
        (null_mut(), 0)
    };
    addr_of_mut!((*slot).lp_sockaddr).write_unaligned(ptr);
    addr_of_mut!((*slot).i_sockaddr_length).write_unaligned(length);
    Ok(())
}

unsafe fn addresses(meta: &SocketMeta, out: *mut u8, capacity: i32) -> Result<i32, u32> {
    let size = match meta.family {
        libc::AF_INET => 16,
        libc::AF_INET6 => 28,
        _ => return Err(WSAEAFNOSUPPORT),
    };
    let needed = size_of::<CsAddrInfo>() + 2 * size;
    if capacity < needed as i32 {
        return Err(WSAEFAULT);
    }
    writable(out, needed)?;
    let protocol = socket_protocol(meta).ok_or(WSAEPROTONOSUPPORT)?;
    let header = out.cast::<CsAddrInfo>();
    let local = out.add(size_of::<CsAddrInfo>());
    write_endpoint(
        addr_of_mut!((*header).local_addr),
        local,
        size as i32,
        endpoint(meta.fd, false).ok(),
    )?;
    write_endpoint(
        addr_of_mut!((*header).remote_addr),
        local.add(size),
        size as i32,
        endpoint(meta.fd, true).ok(),
    )?;
    addr_of_mut!((*header).i_socket_type).write_unaligned(protocol.sock_type);
    addr_of_mut!((*header).i_protocol).write_unaligned(protocol.protocol);
    Ok(needed as i32)
}

pub(super) unsafe fn query(s: usize, option: i32, out: *mut u8, len: *mut i32) -> Result<(), u32> {
    // Do not allow close/dup2 to replace a descriptor between the two
    // queries used for a single CSADDR_INFO.
    let sockets = SOCKETS.lock().unwrap();
    let meta = sockets.get(&s).ok_or(WSAENOTSOCK)?;
    writable(len, 1)?;
    let capacity = len.read_unaligned();
    if option == BSP_STATE {
        len.write_unaligned(addresses(meta, out, capacity)?);
        return Ok(());
    }
    if capacity < 4 {
        return Err(WSAEFAULT);
    }
    writable(out, 4)?;
    let value = match option {
        // Darwin returns ENOPROTOOPT for SO_ACCEPTCONN. Track successful
        // listen calls on the shared socket object, as Wine's server does.
        ACCEPTCONN => u32::from(meta.listening()),
        CONNECT_TIME => {
            // A nonblocking connection can finish before the guest has
            // observed FD_CONNECT. getpeername never consumes SO_ERROR.
            if meta.connecting && !meta.connected() && endpoint(meta.fd, true).is_ok() {
                meta.set_connected(true);
            }
            meta.shared.elapsed(meta.sock_type, Instant::now())
        }
        _ => return Err(WSAENOPROTOOPT),
    };
    out.cast::<u32>().write_unaligned(value);
    len.write_unaligned(4);
    Ok(())
}

pub(super) unsafe fn update_context(s: usize, listener: Option<usize>) -> Result<(), u32> {
    let mut sockets = SOCKETS.lock().unwrap();
    if let Some(listener) = listener {
        let source = sockets.get(&listener).ok_or(WSAENOTSOCK)?;
        if !source.listening() || listener == s {
            return Err(WSAEINVAL);
        }
    }
    let meta = sockets.get_mut(&s).ok_or(WSAENOTSOCK)?;
    // The context options finalize a completed AcceptEx/ConnectEx. They
    // cannot turn a disconnected native socket into a connected one.
    if endpoint(meta.fd, true).is_err() {
        return Err(WSAENOTCONN);
    }
    meta.bound = true;
    meta.connecting = false;
    meta.set_connected(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_startups_keep_sockets_alive_until_final_cleanup() {
        unsafe {
            let prior = STARTUPS.load(Ordering::Acquire);
            let mut data = [0u8; 408];
            assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
            assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
            let s = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_ne!(s, INVALID_SOCKET);
            let fd = lookup_fd(s).unwrap();
            assert_eq!(WSACleanup(), 0);
            assert_eq!(lookup_fd(s), Some(fd));
            assert_eq!(WSACleanup(), 0);
            assert_eq!(STARTUPS.load(Ordering::Acquire), prior);
            if prior == 0 {
                assert_eq!(lookup_fd(s), None);
                assert!(external_io_event(s as HANDLE).is_none());
                assert_eq!(closesocket(s), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAENOTSOCK as i32);
            } else {
                // Other consumers still hold Winsock startup references.
                assert_eq!(lookup_fd(s), Some(fd));
                assert_eq!(closesocket(s), 0);
            }
        }
    }

    #[test]
    fn cleanup_silently_aborts_pending_overlapped_and_releases_handle() {
        unsafe {
            let s = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            assert_ne!(s, INVALID_SOCKET);
            let event = WSACreateEvent();
            assert!(!event.is_null());
            let mut bytes = [0xa5u8; size_of::<OVERLAPPED>() + 2];
            let ov = bytes.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            addr_of_mut!((*ov).h_event).write_unaligned(event);
            store_ov_internal_high(ov, 99);
            store_ov_internal(ov, STATUS_PENDING);
            let tid = crate::teb::thread_id();
            // A deliberately unpolled request models pending I/O without
            // creating network traffic or issuing a receive.
            ASYNC_IO.inner.lock().unwrap().ops.push(PendingSocketOp {
                socket_handle: s,
                secondary_socket: None,
                poll_fd: -1,
                poll_events: 0,
                overlapped: ov as usize,
                issuing_tid: tid,
                issuing_thread: None,
                completion_routine: 0,
                completion_binding: None,
                kind: AsyncOpKind::RecvMsg {
                    lp_msg: 0,
                    bufs: Vec::new(),
                    pflags: 0,
                    is_stream: false,
                },
            });
            assert!(thread_io_pending(tid));
            let detached = SOCKETS.lock().unwrap().remove(&s).unwrap();
            release_cleanup_sockets(HashMap::from([(s, detached)]));
            assert_eq!(load_ov_internal(ov), STATUS_CANCELLED);
            assert_eq!(load_ov_internal_high(ov), 0);
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(event, 0),
                WAIT_TIMEOUT
            );
            assert!(external_io_event(s as HANDLE).is_none());
            assert!(!ASYNC_IO
                .inner
                .lock()
                .unwrap()
                .ops
                .iter()
                .any(|op| op.socket_handle == s));
            assert_eq!(WSACloseEvent(event), TRUE);
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn socket_selects_omitted_fields_and_checks_protocol_info_family() {
        unsafe {
            let tcp = find_socket_protocol(0, 0, libc::IPPROTO_TCP).unwrap();
            for (family, kind, proto, expected_af, expected_kind, expected_proto) in [
                (
                    0,
                    0,
                    libc::IPPROTO_TCP,
                    tcp.family,
                    libc::SOCK_STREAM,
                    libc::IPPROTO_TCP,
                ),
                (
                    AF_INET.into(),
                    0,
                    libc::IPPROTO_UDP,
                    AF_INET.into(),
                    libc::SOCK_DGRAM,
                    libc::IPPROTO_UDP,
                ),
                (
                    AF_INET6.into(),
                    libc::SOCK_STREAM,
                    0,
                    AF_INET6.into(),
                    libc::SOCK_STREAM,
                    libc::IPPROTO_TCP,
                ),
            ] {
                let s = socket(family, kind, proto);
                assert_ne!(s, INVALID_SOCKET);
                let meta = lookup_meta(s).unwrap();
                assert_eq!(meta.family, win_af_to_posix(expected_af).unwrap());
                assert_eq!(
                    (meta.sock_type, meta.protocol),
                    (expected_kind, expected_proto)
                );
                assert_eq!(closesocket(s), 0);
            }
            assert_eq!(socket(0, libc::SOCK_STREAM, 0), INVALID_SOCKET);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            assert_eq!(
                socket(0x10002, libc::SOCK_STREAM, libc::IPPROTO_TCP),
                INVALID_SOCKET
            );
            assert_eq!(WSAGetLastError(), WSAEAFNOSUPPORT as i32);

            let mut bytes = vec![0xa5u8; protocol_info_size(true) + 2];
            let info = bytes.as_mut_ptr().add(1);
            tcp.write_info(info, true);
            let original = bytes.clone();
            let s = WSASocketW(-1, -1, -1, info.cast(), 0, WSA_FLAG_OVERLAPPED);
            assert_ne!(s, INVALID_SOCKET);
            assert_eq!(lookup_meta(s).unwrap().protocol, libc::IPPROTO_TCP);
            assert_eq!(closesocket(s), 0);
            assert_eq!(bytes, original);
            info.add(76).cast::<i32>().write_unaligned(0);
            assert_eq!(WSASocketA(0, 0, 0, info.cast(), 0, 0), INVALID_SOCKET);
            assert_eq!(WSAGetLastError(), WSAEAFNOSUPPORT as i32);
            assert_eq!(
                WSASocketW(-1, -1, -1, 1usize as *const c_void, 0, 0),
                INVALID_SOCKET
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
        }
    }

    #[test]
    fn open_type_is_thread_local_and_explicit_socket_flags_override_it() {
        unsafe {
            let previous = OPEN_TYPE.get();
            let mut bytes = [0xa5u8; 11];
            let value = bytes.as_mut_ptr().add(1);
            let size = bytes.as_mut_ptr().add(6).cast::<i32>();
            value.cast::<i32>().write_unaligned(0x10);
            size.write_unaligned(3);
            assert_eq!(
                setsockopt(INVALID_SOCKET, 0xffff, OPENTYPE, value, 3),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(
                getsockopt(INVALID_SOCKET, 0xffff, OPENTYPE, value, size),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            assert_eq!(setsockopt(INVALID_SOCKET, 0xffff, OPENTYPE, value, -1), 0);
            assert_eq!(WSAGetLastError(), 0);
            value.cast::<i32>().write_unaligned(0);
            size.write_unaligned(-1);
            assert_eq!(getsockopt(INVALID_SOCKET, 0xffff, OPENTYPE, value, size), 0);
            assert_eq!(value.cast::<i32>().read_unaligned(), 0x10);
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!((bytes[0], bytes[5], bytes[10]), (0xa5, 0xa5, 0xa5));
            assert!(std::thread::spawn(default_overlapped).join().unwrap());

            let sync = socket(AF_INET.into(), libc::SOCK_DGRAM, 0);
            let asynchronous = WSASocketW(
                AF_INET.into(),
                libc::SOCK_DGRAM,
                0,
                std::ptr::null(),
                0,
                WSA_FLAG_OVERLAPPED,
            );
            assert!(!lookup_meta(sync).unwrap().overlapped);
            assert!(lookup_meta(asynchronous).unwrap().overlapped);
            // Model a completion that raced ahead of the submission return.
            let mut storage = [0xa5u8; size_of::<OVERLAPPED>() + 2];
            let ov = storage.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            store_ov_internal_high(ov, 37);
            store_ov_internal(ov, STATUS_SUCCESS);
            let count = value.cast::<u32>();
            let flags = size.cast::<u32>();
            assert_eq!(pending(asynchronous, ov, count, flags), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(count.read_unaligned(), 0x10);
            assert_eq!(pending(sync, ov, count, flags), 0);
            assert_eq!(count.read_unaligned(), 37);
            assert_eq!(flags.read_unaligned(), 0);
            assert_eq!(storage[0], 0xa5);
            assert_eq!(storage[storage.len() - 1], 0xa5);
            assert_eq!(closesocket(asynchronous), 0);
            assert_eq!(closesocket(sync), 0);
            OPEN_TYPE.set(previous);
        }
    }

    #[test]
    fn unbound_sockets_report_no_listener_time_or_addresses() {
        unsafe {
            for (family, bytes) in [(AF_INET, 72), (AF_INET6, 96)] {
                for (kind, protocol) in [
                    (libc::SOCK_STREAM, libc::IPPROTO_TCP),
                    (libc::SOCK_DGRAM, libc::IPPROTO_UDP),
                ] {
                    let s = socket(family.into(), kind, 0);
                    assert_ne!(s, INVALID_SOCKET);
                    let mut storage = [0xa5u8; 98];
                    let out = storage.as_mut_ptr().add(1);
                    let mut sizes = [0xb6u8; 6];
                    let len = sizes.as_mut_ptr().add(1).cast::<i32>();
                    len.write_unaligned(bytes - 1);
                    assert_eq!(getsockopt(s, 0xffff, BSP_STATE, out, len), SOCKET_ERROR);
                    assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                    assert_eq!(len.read_unaligned(), bytes - 1);
                    assert_eq!(storage, [0xa5; 98]);
                    len.write_unaligned(96);
                    assert_eq!(getsockopt(s, 0xffff, BSP_STATE, out, len), 0);
                    assert_eq!(len.read_unaligned(), bytes);
                    let header = out.cast::<CsAddrInfo>().read_unaligned();
                    assert!(header.local_addr.lp_sockaddr.is_null());
                    assert!(header.remote_addr.lp_sockaddr.is_null());
                    assert_eq!(header.local_addr.i_sockaddr_length, 0);
                    assert_eq!(header.remote_addr.i_sockaddr_length, 0);
                    assert_eq!((header.i_socket_type, header.i_protocol), (kind, protocol));
                    assert!(storage[41..].iter().all(|v| *v == 0xa5));
                    for (opt, expected) in [(ACCEPTCONN, 0u32), (CONNECT_TIME, u32::MAX)] {
                        len.write_unaligned(3);
                        assert_eq!(getsockopt(s, 0xffff, opt, out, len), SOCKET_ERROR);
                        assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
                        len.write_unaligned(6);
                        assert_eq!(getsockopt(s, 0xffff, opt, out, len), 0);
                        assert_eq!(WSAGetLastError(), 0);
                        assert_eq!(len.read_unaligned(), 4);
                        assert_eq!(out.cast::<u32>().read_unaligned(), expected);
                    }
                    // Neither context option can manufacture a connection.
                    assert_eq!(setsockopt(s, 0xffff, 0x7010, null_mut(), 0), SOCKET_ERROR);
                    assert_eq!(WSAGetLastError(), WSAENOTCONN as i32);
                    assert_eq!(
                        setsockopt(s, 0xffff, 0x700b, std::ptr::from_ref(&s).cast(), 8),
                        SOCKET_ERROR
                    );
                    assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
                    assert!(!lookup_meta(s).unwrap().connected());
                    assert_eq!((storage[0], storage[97]), (0xa5, 0xa5));
                    assert_eq!((sizes[0], sizes[5]), (0xb6, 0xb6));
                    assert_eq!(closesocket(s), 0);
                }
            }
        }
    }

    #[test]
    fn socket_name_errors_leave_odd_outputs_intact() {
        unsafe {
            assert_eq!(
                getpeername(INVALID_SOCKET, null_mut(), null_mut()),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAENOTSOCK as i32);
            assert_eq!(
                getsockname(INVALID_SOCKET, null_mut(), null_mut()),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            for (family, size) in [(AF_INET, 16i32), (AF_INET6, 28)] {
                let s = socket(family.into(), libc::SOCK_DGRAM, 0);
                assert_ne!(s, INVALID_SOCKET);
                let mut bytes = [0xa5u8; 35];
                let name = bytes.as_mut_ptr().add(1);
                let length = name.add(28).cast::<i32>();
                length.write_unaligned(size);
                let before = bytes;
                assert_eq!(getsockname(s, name, length), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
                assert_eq!(getpeername(s, null_mut(), null_mut()), SOCKET_ERROR);
                assert_eq!(WSAGetLastError(), WSAENOTCONN as i32);
                assert_eq!(bytes, before);
                assert_eq!(closesocket(s), 0);

                let mut guest = [0x5au8; 28];
                guest[..2].copy_from_slice(&family.to_le_bytes());
                let (native, n) = win_to_posix_sockaddr(guest.as_ptr(), size).unwrap();
                let src = std::ptr::from_ref(&native).cast();
                length.write_unaligned(size - 1);
                let before = bytes;
                assert_eq!(posix_to_win_sockaddr(src, n, name, length), Err(WSAEFAULT));
                assert_eq!(bytes, before);
                length.write_unaligned(size);
                assert_eq!(
                    posix_to_win_sockaddr(src, n, name, 1usize as *mut i32),
                    Err(WSAEFAULT)
                );
                assert_eq!(
                    posix_to_win_sockaddr(src, n, 1usize as *mut u8, length),
                    Err(WSAEFAULT)
                );
                assert_eq!(length.read_unaligned(), size);
                posix_to_win_sockaddr(src, n, name, length).unwrap();
                if family == AF_INET {
                    guest[8..16].fill(0);
                }
                assert_eq!(&bytes[1..1 + size as usize], &guest[..size as usize]);
                assert_eq!((bytes[0], bytes[34]), (0xa5, 0xa5));
                assert_eq!(
                    win_to_posix_sockaddr(1usize as *const u8, size).err(),
                    Some(WSAEFAULT)
                );
            }
        }
    }

    #[test]
    fn endpoint_layout_preserves_native_ports_ipv6_scope_and_relative_pointers() {
        unsafe {
            for (family, size) in [(AF_INET, 16), (AF_INET6, 28)] {
                let mut guest = [0u8; 28];
                guest[..2].copy_from_slice(&family.to_ne_bytes());
                guest[2..4].copy_from_slice(&4317u16.to_be_bytes());
                if family == AF_INET {
                    guest[4..8].copy_from_slice(&[192, 0, 2, 3]);
                } else {
                    guest[8..24].copy_from_slice(&"fe80::2".parse::<Ipv6Addr>().unwrap().octets());
                    guest[24..28].copy_from_slice(&7u32.to_ne_bytes());
                }
                let native = win_to_posix_sockaddr(guest.as_ptr(), size).unwrap();
                let mut bytes = [0xa5; 46];
                let slot = bytes.as_mut_ptr().add(1).cast::<SocketAddress>();
                let address = slot.add(1).cast::<u8>();
                write_endpoint(slot, address, size, Some(native)).unwrap();
                let item = slot.read_unaligned();
                assert_eq!(item.i_sockaddr_length, size);
                assert_eq!(item.lp_sockaddr, address);
                assert_eq!(&bytes[17..17 + size as usize], &guest[..size as usize]);
                assert_eq!((bytes[0], bytes[45]), (0xa5, 0xa5));
            }
        }
    }

    #[test]
    fn connect_time_uses_whole_elapsed_seconds_for_streams_only() {
        let start = Instant::now();
        let state = Shared {
            connected_at: Mutex::new(Some(start)),
            ..Shared::default()
        };
        let now = start + std::time::Duration::from_millis(3700);
        assert_eq!(state.elapsed(libc::SOCK_STREAM, now), 3);
        assert_eq!(state.elapsed(libc::SOCK_DGRAM, now), u32::MAX);
        assert_eq!(Shared::default().elapsed(libc::SOCK_STREAM, now), u32::MAX);
    }

    #[test]
    fn igmp_table_tracks_per_interface_lifetimes_and_prunes_wildcard_handoffs() {
        let mut table = IgmpTable::default();
        let any = [0, 0, 0, 0];
        let if_a = [192, 0, 2, 10];
        let if_b = [192, 0, 2, 11];
        let lo = [127, 0, 0, 1];
        let all = [224, 0, 0, 1];
        let g1 = [239, 1, 2, 2];
        let g2 = [239, 1, 2, 34]; // same bucket (2) as g1

        // Earliest specific owner joins g1 on if_a, then g2 on if_a, then wildcard g1.
        table.add(if_a, g1);
        table.add(if_a, g2);
        table.add(if_b, g2);
        table.add(any, g1);
        // Removing specific (if_a, g1) while wildcard is active retains if_a's original order.
        table.remove(if_a, g1);
        assert_eq!(table.collect(if_a), [all, g2, g1]);
        assert_eq!(table.collect(if_b), [all, g1, g2]);
        assert_eq!(table.collect(lo), [all]);
        assert_eq!(table.collect(any), [all]);

        // Re-acquiring specific (if_a, g1) before wildcard drops carries the original order forward.
        table.add(if_a, g1);
        table.remove(any, g1);
        assert_eq!(table.collect(if_a), [all, g2, g1]);
        assert_eq!(table.collect(if_b), [all, g2]);

        // Dropping the last owner on if_a ends its lifetime; a fresh join moves to bucket head.
        table.remove(if_a, g1);
        assert_eq!(table.collect(if_a), [all, g2]);
        table.add(if_a, g1);
        assert_eq!(table.collect(if_a), [all, g1, g2]);

        // Clean teardown leaves zero retained entries.
        table.remove(if_a, g1);
        table.remove(if_a, g2);
        table.remove(if_b, g2);
        assert!(table.wildcard.is_empty());
        assert!(table.specific.is_empty());
        assert_eq!(table.collect(if_a), [all]);
    }
}
