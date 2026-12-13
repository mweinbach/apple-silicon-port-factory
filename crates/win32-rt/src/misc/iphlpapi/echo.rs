//! Local ICMP datagram transport for IP Helper. Windows contracts and reply
//! layouts from Wine 12.0-rc2 include/{icmpapi,ipexport}.h and
//! dlls/iphlpapi/{iphlpapi_main,tests/iphlpapi}.c. Copyright (C) 2003,
//! 2006 Juan Lang and 2021 Huw Davies, LGPL-2.1-or-later.
//!
//! Only the two literal loopback endpoints are supported. No raw socket,
//! hostname resolution, routing options or user-selected peer is involved.
//! IP Helper returns a count only after a matching kernel reply.

use super::*;
use crate::handles::{self, Event};
use crate::kernel32::threadpool::valid_callback;
use crate::misc::mswsock::storage::{bytes, read, writable};
use std::cell::RefCell;
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const LOCAL4: u32 = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
const LOCAL6: [u8; 16] = Ipv6Addr::LOCALHOST.octets();
const ERROR_INVALID_NETNAME: u32 = 1214;
const IP_NO_RESOURCES: u32 = 11006;
const IP_BAD_OPTION: u32 = 11007;
const IP_PACKET_TOO_BIG: u32 = 11009;
const IP_REQ_TIMED_OUT: u32 = 11010;
const IP_GENERAL_FAILURE: u32 = 11050;
const V4_REPLY: usize = 40;
const V6_REPLY: usize = 36;

#[derive(Clone, Copy)]
enum Peer {
    V4(u32, u32),
    V6([u8; 28], [u8; 28]),
}

impl Peer {
    fn check(self) -> Result<bool, u32> {
        match self {
            Self::V4(src, dst) => {
                if !matches!(src, 0 | LOCAL4) || dst == 0 {
                    return Err(ERROR_INVALID_NETNAME);
                }
                if dst != LOCAL4 {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                Ok(false)
            }
            Self::V6(src, dst) => {
                // Windows permits AF_UNSPEC when the address is supplied.
                for addr in [&src, &dst] {
                    if !matches!(u16::from_le_bytes([addr[0], addr[1]]), 0 | WIN_AF_INET6) {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    if addr[24..] != [0; 4] {
                        return Err(err::ERROR_NOT_SUPPORTED);
                    }
                }
                if (src[8..24] != [0; 16] && src[8..24] != LOCAL6) || dst[8..24] == [0; 16] {
                    return Err(ERROR_INVALID_NETNAME);
                }
                if dst[8..24] != LOCAL6 {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                Ok(true)
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Options {
    ttl: u8,
    tos: u8,
    df: bool,
    zero_hops: bool,
}

impl Options {
    unsafe fn parse(ptr: *const u8, v6: bool) -> Result<Self, u32> {
        if ptr.is_null() {
            return Ok(Self::default());
        }
        let [ttl, tos, flags, length] =
            read(ptr.cast::<[u8; 4]>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
        if length > 40 || flags & !2 != 0 {
            return Err(IP_BAD_OPTION);
        }
        if length != 0 || (v6 && (flags != 0 || tos != 0)) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(Self {
            ttl,
            tos,
            df: flags & 2 != 0,
            zero_hops: v6 && ttl == 0,
        })
    }

    fn apply(self, fd: i32, v6: bool) -> Result<(), u32> {
        let set = |level, option, value: i32| {
            let rc =
                unsafe { libc::setsockopt(fd, level, option, (&value as *const i32).cast(), 4) };
            if rc < 0 {
                Err(IP_BAD_OPTION)
            } else {
                Ok(())
            }
        };
        if self.zero_hops {
            return Err(IP_GENERAL_FAILURE);
        }
        if v6 {
            if self.ttl != 0 {
                set(libc::IPPROTO_IPV6, libc::IPV6_UNICAST_HOPS, self.ttl.into())?;
            }
        } else {
            let ttl = if self.ttl != 0 {
                self.ttl
            } else {
                admin::ipv4_default_ttl().unwrap_or(0)
            };
            if ttl != 0 {
                set(libc::IPPROTO_IP, libc::IP_TTL, ttl.into())?;
            }
            if self.tos != 0 {
                set(libc::IPPROTO_IP, libc::IP_TOS, self.tos.into())?;
            }
            if self.df {
                set(libc::IPPROTO_IP, libc::IP_DONTFRAG, 1)?;
            }
        }
        Ok(())
    }
}

// Always use literal kernel loopback addresses, independent of guest bytes.
fn connect_local(fd: i32, v6: bool) -> Result<(), u32> {
    let rc = unsafe {
        if v6 {
            let mut addr: libc::sockaddr_in6 = std::mem::zeroed();
            addr.sin6_len = std::mem::size_of_val(&addr) as u8;
            addr.sin6_family = libc::AF_INET6 as _;
            addr.sin6_addr.s6_addr = LOCAL6;
            libc::connect(
                fd,
                (&addr as *const libc::sockaddr_in6).cast(),
                addr.sin6_len.into(),
            )
        } else {
            let mut addr: libc::sockaddr_in = std::mem::zeroed();
            addr.sin_len = std::mem::size_of_val(&addr) as u8;
            addr.sin_family = libc::AF_INET as _;
            addr.sin_addr.s_addr = LOCAL4;
            libc::connect(
                fd,
                (&addr as *const libc::sockaddr_in).cast(),
                addr.sin_len.into(),
            )
        }
    };
    if rc < 0 {
        Err(errno_to_win32(last_errno()))
    } else {
        Ok(())
    }
}

fn checksum(packet: &[u8]) -> u16 {
    let mut sum = packet.chunks(2).fold(0u32, |acc, pair| {
        acc + u16::from_be_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]) as u32
    });
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

pub(super) struct Echo {
    pub(super) data: Vec<u8>,
    pub(super) ttl: u8,
    pub(super) tos: u8,
    elapsed: u32,
}

fn parse_packet(packet: &[u8], sent: &[u8], v6: bool, elapsed: u32) -> Option<Echo> {
    // Darwin's IPv4 ICMP datagram socket includes the IP header. ICMPv6
    // receives just the ICMP message and the kernel handles the checksum.
    let (message, ttl, tos) = if v6 {
        (packet, 0, 0)
    } else {
        if packet.len() < 20
            || packet[0] >> 4 != 4
            || packet[9] != libc::IPPROTO_ICMP as u8
            || packet[12..16] != Ipv4Addr::LOCALHOST.octets()
        {
            return None;
        }
        let header = (packet[0] as usize & 15) * 4;
        if header < 20 {
            return None;
        }
        (packet.get(header..)?, packet[8], packet[1])
    };
    if message.len() < 8
        || message.len() != sent.len()
        || message[0] != if v6 { 129 } else { 0 }
        || message[1] != 0
        || message[4..] != sent[4..]
        || (!v6 && checksum(message) != 0)
    {
        return None;
    }
    Some(Echo {
        data: message[8..].to_vec(),
        ttl,
        tos,
        elapsed,
    })
}

struct Request {
    socket: OwnedFd,
    options: Options,
    v6: bool,
    data: Vec<u8>,
    timeout: Duration,
}

impl Request {
    unsafe fn new(
        handle: HANDLE,
        v6: bool,
        data: *const u8,
        size: u16,
        options: *const u8,
        timeout: u32,
    ) -> Result<Self, u32> {
        if usize::from(size) > if v6 { 65_527 } else { 65_507 } {
            return Err(IP_PACKET_TOO_BIG);
        }
        Ok(Self {
            options: Options::parse(options, v6)?,
            data: bytes(data, size.into()).map_err(|_| ERROR_INVALID_PARAMETER)?,
            socket: icmp::take_socket(handle, v6)?,
            v6,
            timeout: Duration::from_millis(timeout.into()),
        })
    }

    fn perform(self) -> Result<Echo, u32> {
        static SEQUENCE: AtomicU32 = AtomicU32::new(1);
        let fd = self.socket.as_raw_fd();
        self.options.apply(fd, self.v6)?;
        connect_local(fd, self.v6)?;
        let mut packet = vec![0u8; 8];
        packet[0] = if self.v6 { 128 } else { 8 };
        packet[4..8].copy_from_slice(&SEQUENCE.fetch_add(1, Ordering::Relaxed).to_be_bytes());
        packet.extend_from_slice(&self.data);
        if !self.v6 {
            let check = checksum(&packet);
            packet[2..4].copy_from_slice(&check.to_be_bytes());
        }
        let mut received = vec![0u8; packet.len() + 60];
        let start = Instant::now();
        let sent =
            unsafe { libc::send(fd, packet.as_ptr().cast(), packet.len(), libc::MSG_DONTWAIT) };
        if sent < 0 {
            return Err(match last_errno() {
                libc::EMSGSIZE => IP_PACKET_TOO_BIG,
                libc::ENOBUFS | libc::ENOMEM => IP_NO_RESOURCES,
                code => errno_to_win32(code),
            });
        }
        if sent as usize != packet.len() {
            return Err(IP_GENERAL_FAILURE);
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let remaining = self.timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(IP_REQ_TIMED_OUT);
            }
            let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
            let rc = unsafe { libc::poll(&mut pfd, 1, millis) };
            if rc == 0 || (rc < 0 && last_errno() == libc::EINTR) {
                continue;
            }
            if rc < 0 || pfd.revents & libc::POLLIN == 0 {
                return Err(IP_GENERAL_FAILURE);
            }
            let len = unsafe {
                libc::recv(
                    fd,
                    received.as_mut_ptr().cast(),
                    received.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if len < 0 {
                match last_errno() {
                    libc::EINTR | libc::EAGAIN => continue,
                    code => return Err(errno_to_win32(code)),
                }
            }
            let elapsed = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
            if let Some(reply) = parse_packet(&received[..len as usize], &packet, self.v6, elapsed)
            {
                return Ok(reply);
            }
        }
    }
}

pub(super) unsafe fn legacy_request(
    handle: HANDLE,
    destination: u32,
    data: *const u8,
    size: u16,
    options: [u8; 4],
) -> Result<Echo, u32> {
    Peer::V4(0, destination).check()?;
    Request::new(handle, false, data, size, options.as_ptr(), 1000)?.perform()
}

#[derive(Clone, Copy)]
struct Output {
    buffer: usize,
    v6: bool,
}

impl Output {
    // The Win64 reply pointers refer into the caller's own allocation.
    unsafe fn publish(self, result: Result<Echo, u32>, pending: bool) -> (u32, usize) {
        let dst = self.buffer as *mut u8;
        let header = if self.v6 { V6_REPLY } else { V4_REPLY };
        let len = header + result.as_ref().map_or(0, |echo| echo.data.len());
        if writable(dst, len).is_err() {
            return (ERROR_INVALID_PARAMETER, 0);
        }
        dst.write_bytes(0, header);
        let echo = match result {
            Ok(value) => value,
            Err(code) => {
                dst.add(if self.v6 { 28 } else { 4 })
                    .cast::<u32>()
                    .write_unaligned(code);
                return (code, header);
            }
        };
        let data = dst.add(header);
        std::ptr::copy_nonoverlapping(echo.data.as_ptr(), data, echo.data.len());
        if self.v6 {
            // IPV6_ADDRESS_EX is byte packed with the address at offset 6.
            dst.add(6).cast::<[u8; 16]>().write_unaligned(LOCAL6);
            dst.add(32).cast::<u32>().write_unaligned(echo.elapsed);
        } else {
            dst.cast::<u32>().write_unaligned(LOCAL4);
            dst.add(8).cast::<u32>().write_unaligned(echo.elapsed);
            dst.add(12)
                .cast::<u16>()
                .write_unaligned(echo.data.len() as u16);
            dst.add(14)
                .cast::<u16>()
                .write_unaligned(u16::from(pending));
            dst.add(16).cast::<*mut u8>().write_unaligned(data);
            dst.add(24).write(echo.ttl);
            dst.add(25).write(echo.tos);
        }
        (0, len)
    }
}

// Keep the callback context on the issuing thread. Termination drops pending
// deliveries; a queued APC carries only a unique integer token. The worker
// owns its datagram descriptor even if IcmpCloseHandle runs in the meantime.
struct Delivery {
    callback: usize,
    context: usize,
    output: Output,
    result: Arc<OnceLock<Result<Echo, u32>>>,
}
thread_local! {
    static DELIVERIES: RefCell<HashMap<usize, Delivery>> = RefCell::new(HashMap::new());
}

unsafe extern "win64" fn deliver(token: usize) {
    let Some(delivery) = DELIVERIES.with(|map| map.borrow_mut().remove(&token)) else {
        return;
    };
    if !valid_callback(delivery.callback) {
        return;
    }
    let Some(result) = Arc::into_inner(delivery.result).and_then(OnceLock::into_inner) else {
        return;
    };
    let (_, bytes) = delivery.output.publish(result, true);
    // The IO_STATUS_BLOCK describes the device I/O. A network failure
    // occupies Status in the reply itself and is read by IcmpParseReplies.
    let iosb = [if bytes == 0 { 0xc000_000dusize } else { 0 }, bytes];
    crate::call_guest8(
        delivery.callback,
        delivery.context as u64,
        iosb.as_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
}

fn schedule_apc(
    request: Request,
    output: Output,
    callback: usize,
    context: usize,
) -> Result<(), u32> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    if !valid_callback(callback) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let owner = crate::thread::current_thread_object().ok_or(err::ERROR_INVALID_HANDLE)?;
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    let result = Arc::new(OnceLock::new());
    DELIVERIES.with(|map| {
        map.borrow_mut().insert(
            token,
            Delivery {
                callback,
                context,
                output,
                result: result.clone(),
            },
        )
    });
    let address = deliver as *const () as usize;
    crate::register_native_va(address as u64, address);
    let task = std::thread::Builder::new()
        .name("icmp-apc".to_owned())
        .spawn(move || {
            let _ = result.set(request.perform());
            drop(result);
            crate::thread::queue_apc(&owner, deliver, token);
        });
    if task.is_err() {
        DELIVERIES.with(|map| map.borrow_mut().remove(&token));
        return Err(IP_NO_RESOURCES);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn submit(
    handle: HANDLE,
    event: HANDLE,
    apc: usize,
    context: usize,
    peer: Peer,
    data: *const u8,
    size: u16,
    options: *const u8,
    reply: *mut u8,
    capacity: u32,
    timeout: u32,
) -> Result<(), u32> {
    if handle.is_null()
        || handle == INVALID_HANDLE_VALUE
        || reply.is_null()
        || capacity == 0
        || (size != 0 && data.is_null())
        || matches!(timeout, 0 | u32::MAX)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let v6 = peer.check()?;
    let required = (if v6 { V6_REPLY } else { V4_REPLY }) + usize::from(size);
    if (capacity as usize) < required {
        return Err(IP_GENERAL_FAILURE);
    }
    writable(reply, required).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let event = if event.is_null() {
        None
    } else {
        Some(handles::get_as::<Event>(event).ok_or(err::ERROR_INVALID_HANDLE)?)
    };
    let request = Request::new(handle, v6, data, size, options, timeout)?;
    let output = Output {
        buffer: reply as usize,
        v6,
    };
    if let Some(event) = event {
        // Event takes precedence when both completion mechanisms are supplied.
        event.reset();
        std::thread::Builder::new()
            .name("icmp-event".to_owned())
            .spawn(move || {
                output.publish(request.perform(), true);
                event.set();
            })
            .map_err(|_| IP_NO_RESOURCES)?;
        Err(err::ERROR_IO_PENDING)
    } else if apc != 0 {
        schedule_apc(request, output, apc, context)?;
        Err(err::ERROR_IO_PENDING)
    } else {
        match output.publish(request.perform(), false).0 {
            0 => Ok(()),
            error => Err(error),
        }
    }
}

fn finish(result: Result<(), u32>) -> u32 {
    crate::teb::set_last_error(result.err().unwrap_or(0));
    u32::from(result.is_ok())
}

pub unsafe extern "win64" fn IcmpSendEcho(
    handle: HANDLE,
    destination: u32,
    data: *const u8,
    size: u16,
    options: *const u8,
    reply: *mut u8,
    capacity: u32,
    timeout: u32,
) -> u32 {
    IcmpSendEcho2(
        handle,
        std::ptr::null_mut(),
        0,
        0,
        destination,
        data,
        size,
        options,
        reply,
        capacity.into(),
        timeout,
    )
}

// Each Win64 tail DWORD takes a separate eight-byte stack slot. Darwin
// packs consecutive u32 values after argument eight, so consume a full
// capacity slot and use its low DWORD before reading Timeout.
pub unsafe extern "win64" fn IcmpSendEcho2(
    handle: HANDLE,
    event: HANDLE,
    apc: usize,
    context: usize,
    destination: u32,
    data: *const u8,
    size: u16,
    options: *const u8,
    reply: *mut u8,
    capacity_slot: u64,
    timeout: u32,
) -> u32 {
    IcmpSendEcho2Ex(
        handle,
        event,
        apc,
        context,
        0,
        destination,
        data,
        size,
        options,
        reply,
        capacity_slot,
        timeout,
    )
}

pub unsafe extern "win64" fn IcmpSendEcho2Ex(
    handle: HANDLE,
    event: HANDLE,
    apc: usize,
    context: usize,
    source: u32,
    destination: u32,
    data: *const u8,
    size: u16,
    options: *const u8,
    reply: *mut u8,
    capacity_slot: u64,
    timeout: u32,
) -> u32 {
    finish(submit(
        handle,
        event,
        apc,
        context,
        Peer::V4(source, destination),
        data,
        size,
        options,
        reply,
        capacity_slot as u32,
        timeout,
    ))
}

pub unsafe extern "win64" fn Icmp6SendEcho2(
    handle: HANDLE,
    event: HANDLE,
    apc: usize,
    context: usize,
    source: *const u8,
    destination: *const u8,
    data: *const u8,
    size: u16,
    options: *const u8,
    reply: *mut u8,
    capacity_slot: u64,
    timeout: u32,
) -> u32 {
    let (Ok(source), Ok(destination)) = (
        read(source.cast::<[u8; 28]>()),
        read(destination.cast::<[u8; 28]>()),
    ) else {
        return finish(Err(ERROR_INVALID_PARAMETER));
    };
    finish(submit(
        handle,
        event,
        apc,
        context,
        Peer::V6(source, destination),
        data,
        size,
        options,
        reply,
        capacity_slot as u32,
        timeout,
    ))
}

pub unsafe extern "win64" fn GetRTTAndHopCount(
    destination: u32,
    hops: *mut u32,
    max_hops: u32,
    time: *mut u32,
) -> BOOL {
    if writable(hops, 1).is_err()
        || writable(time, 1).is_err()
        || max_hops == 0
        || destination == u32::MAX
    {
        return FALSE;
    }
    if destination != LOCAL4 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let handle = IcmpCreateFile();
    if handle == INVALID_HANDLE_VALUE {
        return FALSE;
    }
    // A single hop-limit-one echo is sufficient for the only supported peer.
    let options = [1u8, 0, 0, 0];
    let payload = [0u8; 32];
    let mut reply = [0u8; V4_REPLY + 32];
    let count = IcmpSendEcho(
        handle,
        destination,
        payload.as_ptr(),
        32,
        options.as_ptr(),
        reply.as_mut_ptr(),
        reply.len() as u32,
        5000,
    );
    IcmpCloseHandle(handle);
    if count == 0 {
        return FALSE;
    }
    hops.write_unaligned(1);
    time.write_unaligned(reply.as_ptr().add(8).cast::<u32>().read_unaligned());
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn parse_rejects_wrong_echoes_and_preserves_odd_payload() {
        let request = [8, 0, 0, 0, 0x55, 0x56, 0, 17, 1, 3, 7];
        let mut packet = vec![0; 20];
        packet[0] = 0x45;
        packet[1] = 8;
        packet[8] = 64;
        packet[9] = libc::IPPROTO_ICMP as _;
        packet[12..16].copy_from_slice(&LOCAL4.to_ne_bytes());
        packet.extend_from_slice(&request);
        packet[20] = 0;
        let sum = checksum(&packet[20..]);
        packet[22..24].copy_from_slice(&sum.to_be_bytes());
        let reply = parse_packet(&packet, &request, false, 9).unwrap();
        assert_eq!((reply.ttl, reply.tos, reply.elapsed), (64, 8, 9));
        assert_eq!(reply.data, [1, 3, 7]);
        for prefix in 0..packet.len() {
            assert!(parse_packet(&packet[..prefix], &request, false, 0).is_none());
        }
        for index in [0, 9, 12, 20, 21, 22, 24, 27, 29] {
            packet[index] ^= 1;
            assert!(parse_packet(&packet, &request, false, 0).is_none());
            packet[index] ^= 1;
        }
        let mut ipv6 = request;
        ipv6[0] = 129;
        assert_eq!(
            parse_packet(&ipv6, &request, true, 1).unwrap().data,
            [1, 3, 7]
        );
        ipv6[0] = 128;
        assert!(parse_packet(&ipv6, &request, true, 1).is_none());
    }

    #[test]
    fn reply_offsets_and_consumption_are_independent_of_alignment() {
        unsafe {
            for v6 in [true, false] {
                let mut bytes = [0xa5; 45];
                let dst = bytes.as_mut_ptr().add(1);
                let out = Output {
                    buffer: dst as usize,
                    v6,
                };
                let echo = Echo {
                    elapsed: 8,
                    data: vec![12, 34, 56],
                    ttl: 42,
                    tos: 10,
                };
                let header = if v6 { V6_REPLY } else { V4_REPLY };
                assert_eq!(out.publish(Ok(echo), true), (0, header + 3));
                assert_eq!(&bytes[1 + header..4 + header], &[12, 34, 56]);
                assert_eq!((bytes[0], bytes[4 + header]), (0xa5, 0xa5));
                if v6 {
                    assert_eq!(dst.add(6).cast::<[u8; 16]>().read_unaligned(), LOCAL6);
                    assert_eq!(dst.add(32).cast::<u32>().read_unaligned(), 8);
                    assert_eq!(Icmp6ParseReplies(dst.cast(), 39), 1);
                } else {
                    assert_eq!(dst.cast::<u32>().read_unaligned(), LOCAL4);
                    assert_eq!(dst.add(16).cast::<*mut u8>().read_unaligned(), dst.add(40));
                    assert_eq!(dst.add(24).read(), 42);
                    assert_eq!(IcmpParseReplies(dst.cast(), 43), 1);
                    assert_eq!(IcmpParseReplies(dst.cast(), 43), 0);
                }
                assert_eq!(
                    out.publish(Err(IP_REQ_TIMED_OUT), true),
                    (IP_REQ_TIMED_OUT, header)
                );
                assert_eq!(
                    if v6 {
                        Icmp6ParseReplies(dst.cast(), 39)
                    } else {
                        IcmpParseReplies(dst.cast(), 43)
                    },
                    0
                );
                assert_eq!(crate::teb::last_error(), IP_REQ_TIMED_OUT);
            }
        }
    }

    #[test]
    fn validation_never_touches_invalid_reply_or_opens_remote_destinations() {
        unsafe {
            let mut bytes = [0xa5u8; 46];
            let dst = bytes.as_mut_ptr().add(1);
            assert_eq!(
                IcmpSendEcho(INVALID_HANDLE_VALUE, LOCAL4, null(), 0, null(), dst, 44, 50),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            let event = handles::insert(Arc::new(Event::new(false, false, None)));
            for (addr, size, cap, code) in [
                (LOCAL4, 4, 43, IP_GENERAL_FAILURE),
                (LOCAL4, 4, 0, ERROR_INVALID_PARAMETER),
                (0, 4, 44, ERROR_INVALID_NETNAME),
                (
                    u32::from_ne_bytes([192, 0, 2, 3]),
                    4,
                    44,
                    err::ERROR_NOT_SUPPORTED,
                ),
                (LOCAL4, 4, 44, err::ERROR_INVALID_HANDLE),
            ] {
                assert_eq!(
                    IcmpSendEcho(event, addr, b"data".as_ptr(), size, null(), dst, cap, 50),
                    0
                );
                assert_eq!(crate::teb::last_error(), code);
                assert_eq!(bytes, [0xa5; 46]);
            }
            assert_eq!(
                GetRTTAndHopCount(LOCAL4, dst.cast(), 0, dst.add(4).cast()),
                FALSE
            );
            assert_eq!(
                Icmp6SendEcho2(
                    event,
                    null_mut(),
                    0,
                    0,
                    null(),
                    null(),
                    null(),
                    0,
                    null(),
                    dst,
                    44,
                    50
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(bytes, [0xa5; 46]);
            assert!(handles::close(event));
        }
    }

    #[test]
    fn echo_loopback_and_event_survive_handle_close() {
        unsafe {
            let handle = IcmpCreateFile();
            if handle == INVALID_HANDLE_VALUE {
                assert!(matches!(
                    crate::teb::last_error(),
                    err::ERROR_ACCESS_DENIED | err::ERROR_NOT_SUPPORTED
                ));
                return;
            }
            let mut bytes = [0xa5u8; 47];
            let out = bytes.as_mut_ptr().add(1);
            let request = b"hello";
            let count = IcmpSendEcho(handle, LOCAL4, request.as_ptr(), 5, null(), out, 45, 1000);
            if count == 0 && crate::teb::last_error() == err::ERROR_ACCESS_DENIED {
                assert_eq!(IcmpCloseHandle(handle), TRUE);
                return;
            }
            assert_eq!(count, 1, "loopback error {}", crate::teb::last_error());
            assert_eq!(&bytes[41..46], request);
            assert_eq!(out.add(14).cast::<u16>().read_unaligned(), 0);
            bytes.fill(0xa5);
            let event = handles::insert(Arc::new(Event::new(false, false, None)));
            assert_eq!(
                IcmpSendEcho2Ex(
                    handle,
                    event,
                    0,
                    0,
                    LOCAL4,
                    LOCAL4,
                    request.as_ptr(),
                    5,
                    null(),
                    out,
                    45,
                    1000
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(IcmpCloseHandle(handle), TRUE);
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(event, u32::MAX),
                0
            );
            assert_eq!(IcmpParseReplies(out.cast(), 45), 1);
            assert_eq!(&bytes[41..46], request);
            assert_eq!((bytes[0], bytes[46]), (0xa5, 0xa5));
            assert!(handles::close(event));
        }
    }
}
