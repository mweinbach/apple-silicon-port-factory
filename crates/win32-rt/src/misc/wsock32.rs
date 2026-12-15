//! Winsock 1.1 has its own ordinals and IPv4 socket option numbers. Keep the
//! socket table, startup count and last error shared with Winsock 2.
//!
//! Ordinals and adapters from Wine 12.0-rc2 dlls/wsock32/{wsock32.spec,
//! socket.c,protocol.c}, with include/{mswsock,nspapi}.h.
//! Copyright (C) 1993, 1994, 1996, 1997 John Brezak, Erik Bos, Alex Korobka,
//! 2001 Stefan Leichter, 2003 Juan Lang, 2008 Hans Leidekker and the Wine project.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::ws2_32;

mod control;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "accept"),
    (2, "bind"),
    (3, "closesocket"),
    (4, "connect"),
    (5, "getpeername"),
    (6, "getsockname"),
    (7, "getsockopt"),
    (8, "htonl"),
    (9, "htons"),
    (10, "inet_addr"),
    (11, "inet_ntoa"),
    (12, "ioctlsocket"),
    (13, "listen"),
    (14, "ntohl"),
    (15, "ntohs"),
    (16, "recv"),
    (17, "recvfrom"),
    (18, "select"),
    (19, "send"),
    (20, "sendto"),
    (21, "setsockopt"),
    (22, "shutdown"),
    (23, "socket"),
    (51, "gethostbyaddr"),
    (52, "gethostbyname"),
    (53, "getprotobyname"),
    (54, "getprotobynumber"),
    (55, "getservbyname"),
    (56, "getservbyport"),
    (57, "gethostname"),
    (101, "WSAAsyncSelect"),
    (102, "WSAAsyncGetHostByAddr"),
    (103, "WSAAsyncGetHostByName"),
    (104, "WSAAsyncGetProtoByNumber"),
    (105, "WSAAsyncGetProtoByName"),
    (106, "WSAAsyncGetServByPort"),
    (107, "WSAAsyncGetServByName"),
    (108, "WSACancelAsyncRequest"),
    (109, "WSASetBlockingHook"),
    (110, "WSAUnhookBlockingHook"),
    (111, "WSAGetLastError"),
    (112, "WSASetLastError"),
    (113, "WSACancelBlockingCall"),
    (114, "WSAIsBlocking"),
    (115, "WSAStartup"),
    (116, "WSACleanup"),
    (151, "__WSAFDIsSet"),
    (500, "WEP"),
    (1001, "WsControl"),
    (1100, "inet_network"),
    (1101, "getnetbyname"),
    (1107, "WSARecvEx"),
    (1108, "s_perror"),
    (1109, "GetAddressByNameA"),
    (1110, "GetAddressByNameW"),
    (1111, "EnumProtocolsA"),
    (1112, "EnumProtocolsW"),
    (1113, "GetTypeByNameA"),
    (1114, "GetTypeByNameW"),
    (1117, "SetServiceA"),
    (1118, "SetServiceW"),
    (1119, "GetServiceA"),
    (1120, "GetServiceW"),
    (1140, "TransmitFile"),
    (1141, "AcceptEx"),
    (1142, "GetAcceptExSockaddrs"),
];

pub use super::ws2_32::{
    __WSAFDIsSet, accept, bind, closesocket, connect, gethostbyaddr, gethostbyname, gethostname,
    getpeername, getprotobyname, getprotobynumber, getservbyname, getservbyport, getsockname,
    htonl, htons, inet_addr, inet_ntoa, ioctlsocket, listen, ntohl, ntohs, recv, recvfrom, select,
    send, sendto, shutdown, socket, WSAAsyncGetHostByAddr, WSAAsyncGetHostByName,
    WSAAsyncGetProtoByName, WSAAsyncGetProtoByNumber, WSAAsyncGetServByName, WSAAsyncGetServByPort,
    WSAAsyncSelect, WSACancelAsyncRequest, WSACancelBlockingCall, WSACleanup, WSAGetLastError,
    WSAIsBlocking, WSASetBlockingHook, WSASetLastError, WSAStartup, WSAUnhookBlockingHook, WEP,
};
// @exports accept bind closesocket connect getpeername getsockname htonl htons inet_addr inet_ntoa
// @exports ioctlsocket listen ntohl ntohs recv recvfrom select send sendto shutdown socket
// @exports gethostbyaddr gethostbyname getprotobyname getprotobynumber getservbyname getservbyport gethostname
// @exports WSAAsyncSelect WSAAsyncGetHostByAddr WSAAsyncGetHostByName WSAAsyncGetProtoByNumber
// @exports WSAAsyncGetProtoByName WSAAsyncGetServByPort WSAAsyncGetServByName WSACancelAsyncRequest
// @exports WSASetBlockingHook WSAUnhookBlockingHook WSACancelBlockingCall WSAIsBlocking
// @exports WSAGetLastError WSASetLastError WSAStartup WSACleanup __WSAFDIsSet WEP

// EnumProtocols uses the Winsock 1.1 PROTOCOL_INFO layout. TransmitFile is a
// direct PE forwarder. Both winsock.h and mswsock.h specify seven arguments,
// including the transmit buffers pointer omitted in wsock32.spec.
pub use super::mswsock::{
    getnetbyname, s_perror, AcceptEx, EnumProtocolsA, EnumProtocolsW, GetAcceptExSockaddrs,
    GetAddressByNameA, GetAddressByNameW, GetServiceA, GetServiceW, GetTypeByNameA, GetTypeByNameW,
    SetServiceA, SetServiceW, TransmitFile, WSARecvEx,
};
// @exports getnetbyname WSARecvEx s_perror GetAddressByNameA GetAddressByNameW
// @exports EnumProtocolsA EnumProtocolsW GetTypeByNameA GetTypeByNameW SetServiceA SetServiceW
// @exports GetServiceA GetServiceW TransmitFile AcceptEx GetAcceptExSockaddrs

fn winsock2_option(level: i32, name: i32) -> i32 {
    match (level, name) {
        (0, 2) => 9,  // IP_MULTICAST_IF
        (0, 3) => 10, // IP_MULTICAST_TTL
        (0, 4) => 11, // IP_MULTICAST_LOOP
        (0, 5) => 12, // IP_ADD_MEMBERSHIP
        (0, 6) => 13, // IP_DROP_MEMBERSHIP
        (0, 7) => 4,  // IP_TTL
        (0, 8) => 3,  // IP_TOS
        (0, 9) => 14, // IP_DONTFRAGMENT
        _ => name,
    }
}

pub unsafe extern "win64" fn getsockopt(
    socket: usize,
    level: i32,
    name: i32,
    value: *mut u8,
    len: *mut i32,
) -> i32 {
    ws2_32::getsockopt(socket, level, winsock2_option(level, name), value, len)
}

pub unsafe extern "win64" fn setsockopt(
    socket: usize,
    level: i32,
    name: i32,
    value: *const u8,
    len: i32,
) -> i32 {
    ws2_32::setsockopt(socket, level, winsock2_option(level, name), value, len)
}

/// Legacy read-only TCP/IP provider queries. The return value carries the
/// error directly. Short replies leave both the buffer and its length intact.
pub unsafe extern "win64" fn WsControl(
    protocol: u32,
    action: u32,
    request: *const u8,
    request_len: *const u32,
    response: *mut u8,
    response_len: *mut u32,
) -> u32 {
    use crate::kernel32::guest::OutputBatch;
    use crate::misc::mswsock::storage::read;
    use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
    use control::*;
    if protocol != 6 || request.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let request_bytes = read(request_len).unwrap_or(0);
    if request_bytes < std::mem::size_of::<ObjectId>() as u32 {
        return ERROR_INVALID_ACCESS;
    }
    let Ok(object) = read(request.cast::<ObjectId>()) else {
        return ERROR_INVALID_ACCESS;
    };
    if response.is_null() || object.kind != INFO_TYPE_PROVIDER {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(error) = check_action(action) {
        return error;
    }
    if response_len.is_null() {
        return ERROR_BAD_ENVIRONMENT;
    }
    // TCP_REQUEST_QUERY_INFORMATION_EX on AMD64 aligns Context[2] at
    // +24. The four bytes after TDIObjectID are padding, not a cookie.
    if object.proxy_entries() && request_bytes > 20 {
        if request_bytes < 40 {
            return ERROR_INVALID_PARAMETER;
        }
        let Ok(context) = read(request.wrapping_add(24).cast::<[u64; 2]>()) else {
            return ERROR_INVALID_ACCESS;
        };
        if context != [0; 2] {
            return ERROR_INVALID_PARAMETER;
        }
    }
    let Some(length) = OutputBatch::capture([(response_len as usize, 4)]) else {
        return ERROR_INVALID_ACCESS;
    };
    let Some(cap) = length.read_count(0) else {
        return ERROR_INVALID_ACCESS;
    };
    let (length, data) = if cap == 0 {
        (length, None)
    } else {
        let Some(pair) = OutputBatch::capture_after(
            Some(length),
            [(response_len as usize, 4), (response as usize, cap as usize)],
        ) else {
            return ERROR_INVALID_ACCESS;
        };
        let [length, data] = pair.into_parts();
        (length, Some(data))
    };
    let bytes = match object.query(cap as usize) {
        Ok(bytes) => bytes,
        Err(error) => return error,
    };
    if bytes.len() > cap as usize {
        return ERROR_LOCK_VIOLATION;
    }
    let len = (bytes.len() as u32).to_le_bytes();
    let published = if bytes.is_empty() {
        length.publish([&len])
    } else {
        data.and_then(|data| data.subrange(0, bytes.len()))
            .and_then(|data| OutputBatch::join([length, data]))
            .is_some_and(|pair| pair.publish([&len, &bytes]))
    };
    if !published {
        return ERROR_INVALID_ACCESS;
    }
    ERROR_SUCCESS
}

/// WSOCK32 parses abbreviated strings as IPv4 addresses before swapping byte
/// order. The BSD network-number parser in MSWSOCK packs each component in 8 bits.
pub unsafe extern "win64" fn inet_network(address: *const u8) -> u32 {
    ntohl(inet_addr(address))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::Guid;
    use crate::kernel32::file::OVERLAPPED;
    use crate::misc::mswsock::{ServiceInfoA, ServiceInfoW, WinNetent};
    use crate::types::{BOOL, HANDLE, LPVOID};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const DLL: &str = "wsock32.dll";

    #[test]
    fn fixed_slots_are_unique_and_use_the_correct_provider() {
        let legacy = crate::find_builtin("WSOCK32.DLL").unwrap();
        assert_eq!(legacy.name, DLL);
        assert_eq!(legacy.exports.len(), ORDINALS.len());
        assert!(ORDINALS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for &(slot, name) in ORDINALS {
            let target = crate::lookup(DLL, name).unwrap();
            assert_eq!(crate::lookup_ordinal(DLL, slot), Some(target), "{name}");
            let shared = match slot {
                7 | 21 | 1001 | 1100 => continue,
                1101..=1142 => "mswsock.dll",
                _ => "ws2_32.dll",
            };
            assert_eq!(crate::lookup(shared, name), Some(target), "{slot} {name}");
        }
        for slot in [
            0, 24, 50, 58, 100, 117, 150, 1000, 1102, 1106, 1115, 1116, 1130, 1143,
        ] {
            assert_eq!(crate::lookup_ordinal(DLL, slot), None, "{slot}");
        }
        for name in [
            "WSASocketW",
            "WSARecv",
            "WSAEnumProtocolsA",
            "GetNameByTypeA",
            "rcmd",
        ] {
            assert_eq!(crate::lookup(DLL, name), None, "{name}");
        }
        for (slot, old, new) in [
            (10, "inet_addr", "ioctlsocket"),
            (11, "inet_ntoa", "inet_addr"),
            (12, "ioctlsocket", "inet_ntoa"),
            (1142, "GetAcceptExSockaddrs", "getsockopt"),
        ] {
            let old_target = crate::lookup_ordinal(DLL, slot).unwrap();
            let new_target = crate::lookup_ordinal("ws2_32.dll", slot).unwrap();
            assert_eq!(crate::lookup(DLL, old), Some(old_target));
            assert_eq!(crate::lookup("ws2_32.dll", new), Some(new_target));
            assert_ne!(old_target, new_target);
        }
    }

    #[test]
    fn extension_slots_have_the_win64_prototypes() {
        macro_rules! check {
            ($slot:literal, $entry:ident, ($($arg:ty),*) -> $ret:ty) => {{
                let f: unsafe extern "win64" fn($($arg),*) -> $ret = $entry;
                assert_eq!(crate::lookup_ordinal(DLL, $slot), Some(f as *const ()));
            }};
        }
        check!(10, inet_addr, (*const u8) -> u32);
        check!(11, inet_ntoa, (u32) -> *mut u8);
        check!(12, ioctlsocket, (usize, i32, *mut u32) -> i32);
        check!(109, WSASetBlockingHook, (usize) -> usize);
        check!(110, WSAUnhookBlockingHook, () -> i32);
        check!(113, WSACancelBlockingCall, () -> i32);
        check!(114, WSAIsBlocking, () -> BOOL);
        check!(1001, WsControl, (u32, u32, *const u8, *const u32, *mut u8, *mut u32) -> u32);
        check!(1100, inet_network, (*const u8) -> u32);
        check!(1101, getnetbyname, (*const u8) -> *mut WinNetent);
        check!(1107, WSARecvEx, (usize, *mut u8, i32, *mut i32) -> i32);
        check!(1108, s_perror, (*const u8) -> ());
        check!(1109, GetAddressByNameA, (u32, *const Guid, *const u8, *const i32, u32, LPVOID, *mut u8, *mut u32, *mut u8, *mut u32) -> i32);
        check!(1110, GetAddressByNameW, (u32, *const Guid, *const u16, *const i32, u32, LPVOID, *mut u8, *mut u32, *mut u16, *mut u32) -> i32);
        check!(1111, EnumProtocolsA, (*const i32, *mut u8, *mut u32) -> i32);
        check!(1112, EnumProtocolsW, (*const i32, *mut u8, *mut u32) -> i32);
        check!(1113, GetTypeByNameA, (*const u8, *mut Guid) -> i32);
        check!(1114, GetTypeByNameW, (*const u16, *mut Guid) -> i32);
        check!(1117, SetServiceA, (u32, u32, u32, *const ServiceInfoA, LPVOID, *mut u32) -> i32);
        check!(1118, SetServiceW, (u32, u32, u32, *const ServiceInfoW, LPVOID, *mut u32) -> i32);
        check!(1119, GetServiceA, (u32, *const Guid, *const u8, u32, *mut u8, *mut u32, LPVOID) -> i32);
        check!(1120, GetServiceW, (u32, *const Guid, *const u16, u32, *mut u8, *mut u32, LPVOID) -> i32);
        check!(1140, TransmitFile, (usize, HANDLE, u32, u32, *mut OVERLAPPED, *const c_void, u32) -> BOOL);
        check!(1141, AcceptEx, (usize, usize, *mut u8, u32, u32, u32, *mut u32, *mut OVERLAPPED) -> BOOL);
        check!(1142, GetAcceptExSockaddrs, (*const u8, u32, u32, u32, *mut *mut u8, *mut i32, *mut *mut u8, *mut i32) -> ());
    }

    #[test]
    fn wep_is_the_shared_legacy_exit_hook_and_preserves_startup() {
        type ExitHook = unsafe extern "win64" fn();
        let _: ExitHook = WEP;
        // Empty functions can have separate codegen-unit copies. Compare
        // both registered addresses and call the actual exported pointer.
        let slot = crate::lookup("ws2_32.dll", "WEP").unwrap();
        assert!(!crate::is_wine_stub(slot));
        for dll in [DLL, "ws2_32.dll"] {
            assert_eq!(crate::lookup_ordinal(dll, 500), Some(slot));
            assert_eq!(crate::lookup(dll, "WEP"), Some(slot));
            assert_eq!(crate::lookup_ordinal(dll, 499), None);
            assert_eq!(crate::lookup_ordinal(dll, 501), None);
        }
        unsafe {
            let mut data = [0u8; 408];
            assert_eq!(WSAStartup(0x0202, data.as_mut_ptr()), 0);
            WSASetLastError(0x1234);
            let hook: ExitHook = std::mem::transmute(slot);
            hook();
            assert_eq!(WSAGetLastError(), 0x1234);
            assert_eq!(WSACleanup(), 0);
        }
    }

    #[test]
    fn control_provider_types_and_short_output() {
        unsafe {
            let mut input = [0u8; 26];
            let object = input.as_mut_ptr().add(1);
            let req_len = object.add(20).cast::<u32>();
            object
                .cast::<[u32; 5]>()
                .write_unaligned([0x400, 0, 0x100, 0x100, 1]);
            req_len.write_unaligned(20);
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1);
            let len = out.add(4).cast::<u32>();
            len.write_unaligned(3);
            assert_eq!(WsControl(6, 0, object, req_len, out, len), 33);
            assert_eq!(len.read_unaligned(), 3);
            assert_eq!(out.cast::<u32>().read_unaligned(), 0xa5a5_a5a5);
            len.write_unaligned(4);
            assert_eq!(WsControl(6, 0, object, req_len, out, len), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), 0x404);
            assert_eq!(len.read_unaligned(), 4);
            assert_eq!(WsControl(6, 0, object, req_len, out, null_mut()), 10);
            assert_eq!(WsControl(6, 0, object, null(), out, len), 12);
            assert_eq!(WsControl(6, 0, object, req_len, null_mut(), len), 87);
            assert_eq!(WsControl(6, 2, object, req_len, out, len), 10045);
            assert_eq!(WsControl(17, 0, object, req_len, out, len), 87);
            req_len.write_unaligned(19);
            assert_eq!(WsControl(6, 0, object, req_len, out, len), 12);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn control_checks_capacity_and_aligned_amd64_context_before_query() {
        unsafe {
            let mut q = [0x280u32, u32::MAX, 0x300, 0x100, 0x101, 0xcccccccc, 0, 0, 0, 0];
            let mut buf = [0xaaaau32, 0xbbbb, 12];
            let out = buf.as_mut_ptr().cast();
            let n = buf.as_mut_ptr().add(2);
            let request = q.as_ptr().cast();
            assert_eq!(WsControl(6, 0, request, &40, out, n), 12);
            assert_eq!(WsControl(6, 0, request, &40, n.cast(), n), 12);
            for i in 6..10 {
                q[i] = 1;
                assert_eq!(WsControl(6, 0, q.as_ptr().cast(), &40, out, n), 87);
                q[i] = 0;
            }
            assert_eq!(WsControl(6, 0, q.as_ptr().cast(), &36, out, n), 87);
            assert_eq!(buf, [0xaaaa, 0xbbbb, 12]);
        }
    }

    #[test]
    fn control_distinguishes_unavailable_actions_from_invalid_queries() {
        unsafe {
            let mut result = [0xa5; 24];
            let out = result.as_mut_ptr();
            let request_len = 20;
            let mut length = 24;
            let request = [0x400u32, 0, 0x100, 0x100, 1];
            for action in [1, 2, 3, u32::MAX] {
                assert_eq!(
                    WsControl(
                        6,
                        action,
                        request.as_ptr().cast(),
                        &request_len,
                        out,
                        &mut length
                    ),
                    10045
                );
                assert_eq!(length, 24);
                assert_eq!(result, [0xa5; 24]);
            }
            // A table on an unknown entity, a provider kind with an
            // unsupported class, and an invalid protocol information ID.
            for query in [
                [0x777u32, 0, 0x200, 0x100, 0x101],
                [0x400, 0, 0x300, 0x100, 1],
                [0x400, 0, 0x200, 0x100, 0x199],
            ] {
                assert_eq!(
                    WsControl(6, 0, query.as_ptr().cast(), &request_len, out, &mut length),
                    10
                );
                assert_eq!(length, 24);
                assert_eq!(result, [0xa5; 24]);
            }
            assert_eq!(
                WsControl(6, 2, request.as_ptr().cast(), &19, out, &mut length),
                12
            );
            assert_eq!(
                WsControl(
                    17,
                    2,
                    request.as_ptr().cast(),
                    &request_len,
                    out,
                    &mut length
                ),
                87
            );
            assert_eq!(result, [0xa5; 24]);
        }
    }

    #[test]
    fn legacy_ipv4_numbers_and_failures() {
        for (name, mapped) in (1..=10).zip([1, 9, 10, 11, 12, 13, 4, 3, 14, 10]) {
            assert_eq!(winsock2_option(0, name), mapped);
            for level in [6, 17, 41, 0xffff] {
                assert_eq!(winsock2_option(level, name), name);
            }
        }
        unsafe {
            let bits = inet_addr(c"192.0.2.31".as_ptr().cast());
            assert_eq!(bits.to_ne_bytes(), [192, 0, 2, 31]);
            assert_eq!(
                crate::strings::read_ansi_z(inet_ntoa(bits), 16),
                "192.0.2.31"
            );
            assert_eq!(inet_network(c"192.0.2.31".as_ptr().cast()), 0xc000_021f);
            assert_eq!(inet_network(c"127.1".as_ptr().cast()), 0x7f00_0001);
            assert_eq!(inet_network(c"256.1.0.1".as_ptr().cast()), u32::MAX);
            assert_eq!(inet_network(null()), u32::MAX);
            let mut marker = 0x1122_3344;
            assert_eq!(ioctlsocket(usize::MAX, 0x4004_667f, &mut marker), -1);
            assert_eq!(WSAGetLastError(), 10038);
            assert_eq!(marker, 0x1122_3344);
            assert_eq!(setsockopt(usize::MAX, 0, 7, null(), 0), -1);
            assert_eq!(WSAGetLastError(), 10038);
            assert_eq!(getsockopt(usize::MAX, 0, 7, null_mut(), null_mut()), -1);
            assert_eq!(WSAGetLastError(), 10038);
        }
    }

    #[test]
    fn accept_ex_address_view_uses_unaligned_caller_storage() {
        unsafe {
            let mut buffer = [0u8; 83];
            let out = buffer.as_mut_ptr();
            // Three bytes of receive data, then the two provider address slots.
            out.add(3).cast::<u16>().write_unaligned(2);
            out.add(35).cast::<u16>().write_unaligned(23);
            let mut result = [0xa5u8; 26];
            let storage = result.as_mut_ptr().add(1);
            let local = storage.cast::<*mut u8>();
            let local_len = storage.add(8).cast::<i32>();
            let remote = storage.add(12).cast::<*mut u8>();
            let remote_len = storage.add(20).cast::<i32>();
            GetAcceptExSockaddrs(out, 3, 32, 48, local, local_len, remote, remote_len);
            assert_eq!(local.read_unaligned(), out.add(3));
            assert_eq!(remote.read_unaligned(), out.add(35));
            assert_eq!(local_len.read_unaligned(), 16);
            assert_eq!(remote_len.read_unaligned(), 28);
            GetAcceptExSockaddrs(null(), 3, 32, 48, local, local_len, remote, remote_len);
            assert!(local.read_unaligned().is_null());
            assert!(remote.read_unaligned().is_null());
            assert_eq!(local_len.read_unaligned(), 0);
            assert_eq!(remote_len.read_unaligned(), 0);
            assert_eq!((result[0], result[25]), (0xa5, 0xa5));
        }
    }
}
