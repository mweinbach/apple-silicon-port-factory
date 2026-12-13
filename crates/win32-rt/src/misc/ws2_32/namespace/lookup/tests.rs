use super::*;
use crate::com::guid;
use crate::misc::ws2_32::{WSACleanup, WSAGetLastError, WSAStartup};
use crate::strings::{read_ansi_z, read_wide_z};
use std::ptr::{null, null_mut};

struct Session;

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { assert_eq!(WSACleanup(), 0) };
    }
}

unsafe fn session() -> Session {
    let mut data = [0; 408];
    assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
    Session
}

fn query(id: &Guid) -> Query {
    Query {
        size: size_of::<Query>() as u32,
        id,
        namespace: NS_TCPIP_LOCAL,
        ..unsafe { std::mem::zeroed() }
    }
}

fn input_ptr<T>(value: &T) -> *const u8 {
    std::ptr::from_ref(value).cast()
}

fn check_member<T>(p: *const T, out: &[u8]) {
    let start = out.as_ptr() as usize;
    assert!(start <= p as usize && p as usize + size_of::<T>() <= start + out.len());
}

#[test]
fn service_export_abis_and_dll_boundaries() {
    macro_rules! check {
        ($name:ident, $($arg:ty),+) => {{
            let f: unsafe extern "win64" fn($($arg),+) -> i32 = $name;
            assert_eq!(crate::lookup("ws2_32.dll", stringify!($name)), Some(f as *const ()));
            assert_eq!(crate::lookup("wsock32.dll", stringify!($name)), None);
            assert_eq!(crate::lookup("mswsock.dll", stringify!($name)), None);
        }};
    }
    check!(WSAInstallServiceClassA, *const u8);
    check!(WSAInstallServiceClassW, *const u8);
    check!(WSARemoveServiceClass, *const Guid);
    check!(
        WSAGetServiceClassNameByClassIdA,
        *const Guid,
        *mut u8,
        *mut u32
    );
    check!(
        WSAGetServiceClassNameByClassIdW,
        *const Guid,
        *mut u16,
        *mut u32
    );
    check!(
        WSAGetServiceClassInfoA,
        *const Guid,
        *const Guid,
        *mut u32,
        *mut u8
    );
    check!(
        WSAGetServiceClassInfoW,
        *const Guid,
        *const Guid,
        *mut u32,
        *mut u8
    );
    check!(WSASetServiceA, *const u8, i32, u32);
    check!(WSASetServiceW, *const u8, i32, u32);
    check!(WSALookupServiceBeginA, *const u8, u32, *mut HANDLE);
    check!(WSALookupServiceBeginW, *const u8, u32, *mut HANDLE);
    check!(WSALookupServiceNextA, HANDLE, u32, *mut u32, *mut u8);
    check!(WSALookupServiceNextW, HANDLE, u32, *mut u32, *mut u8);
    check!(WSALookupServiceEnd, HANDLE);
}

#[test]
fn class_metadata_is_owned_and_crosses_ansi_wide_and_legacy_calls() {
    unsafe {
        let _session = session();
        let id = guid("459231f1-c28c-4a5a-a816-bfc37e2ef351");
        let provider = Guid::from_bytes(TCPIP);
        let mut value = 8101u32;
        let key = NamespaceValue {
            name: c"TcpPort".as_ptr().cast(),
            namespace: NS_TCPIP_LOCAL,
            kind: 4,
            size: 4,
            data: input_ptr(&value),
        };
        let mut unaligned = [0u8; size_of::<NamespaceValue>() + 1];
        let item = unaligned.as_mut_ptr().add(1).cast::<NamespaceValue>();
        item.write_unaligned(key);
        let info = ClassInfo {
            id: &id,
            name: c"LocalShelf".as_ptr().cast(),
            count: 1,
            values: item,
        };
        assert_eq!(WSAInstallServiceClassA(input_ptr(&info)), 0);
        assert_eq!(WSAInstallServiceClassA(input_ptr(&info)), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEALREADY);
        value = 46;
        assert_eq!(value, 46);
        unaligned.fill(0xee);

        let mut dest = Guid::ZERO;
        assert_eq!(
            mswsock::GetTypeByNameA(c"localshelf".as_ptr().cast(), &mut dest),
            0
        );
        assert_eq!(dest, id);
        let mut chars = 2;
        let mut name = [0xacu8; 24];
        let text = name.as_mut_ptr().add(1).cast::<u16>();
        assert_eq!(WSAGetServiceClassNameByClassIdW(&id, text, &mut chars), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        assert_eq!(chars, 11);
        assert_eq!(name, [0xac; 24]);
        assert_eq!(WSAGetServiceClassNameByClassIdW(&id, text, &mut chars), 0);
        assert_eq!(read_wide_z(text, 11), "LocalShelf");
        assert_eq!((name[0], name[23]), (0xac, 0xac));

        let mut out = [0x71; 258];
        let dst = out.as_mut_ptr().add(1);
        let mut len = 1;
        assert_eq!(WSAGetServiceClassInfoW(&provider, &id, &mut len, dst), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        assert!(len > 64 && len <= 256);
        assert_eq!(out, [0x71; 258]);
        assert_eq!(WSAGetServiceClassInfoW(&provider, &id, &mut len, dst), 0);
        let view = &out[1..=len as usize];
        let found = dst.cast::<ClassInfo>().read_unaligned();
        check_member(found.id, view);
        check_member(found.values, view);
        assert_eq!(found.id.read_unaligned(), id);
        assert_eq!(found.count, 1);
        assert_eq!(read_wide_z(found.name.cast(), 32), "LocalShelf");
        let key = found.values.read_unaligned();
        check_member(key.data.cast::<u32>(), view);
        assert_eq!(read_wide_z(key.name.cast(), 16), "TcpPort");
        assert_eq!(
            (key.kind, key.size, key.data.cast::<u32>().read_unaligned()),
            (4, 4, 8101)
        );
        assert_eq!((out[0], out[len as usize + 1]), (0x71, 0x71));
        assert_eq!(WSARemoveServiceClass(&id), 0);
        assert_eq!(WSARemoveServiceClass(&id), -1);
        assert_eq!(WSAGetLastError() as u32, WSATYPE_NOT_FOUND);
        assert_eq!(WSAGetServiceClassNameByClassIdA(&id, dst, &mut len), -1);
        assert_eq!(WSAGetLastError() as u32, WSANO_DATA);
    }
}

fn pair(remote: &mut [u8; 16]) -> CsAddrInfo {
    CsAddrInfo {
        local_addr: SocketAddress {
            lp_sockaddr: null_mut(),
            i_sockaddr_length: 0,
        },
        remote_addr: SocketAddress {
            lp_sockaddr: remote.as_mut_ptr(),
            i_sockaddr_length: 16,
        },
        i_socket_type: 1,
        i_protocol: 6,
    }
}

#[test]
fn multiple_addresses_snapshot_survives_exact_delete_and_short_buffer_retry() {
    unsafe {
        let _session = session();
        let id = guid("459231f1-c28c-4a5a-a816-bfc37e2ef352");
        let class = ClassInfo {
            id: &id,
            name: c"ShelfPorts".as_ptr().cast(),
            count: 0,
            values: null(),
        };
        assert_eq!(WSAInstallServiceClassA(input_ptr(&class)), 0);
        let mut bytes = [7u8, 9, 11];
        let blob = Blob {
            cb_size: 3,
            p_blob_data: bytes.as_mut_ptr(),
        };
        let mut remote = [0u8; 16];
        remote[..8].copy_from_slice(&[2, 0, 0, 80, 192, 0, 2, 19]);
        let addr = pair(&mut remote);
        let mut q = query(&id);
        q.name = c"alpha".as_ptr().cast();
        q.comment = c"local".as_ptr().cast();
        q.version = &[9, 0];
        q.blob = &blob;
        q.addresses = &addr;
        q.count = 1;
        assert_eq!(WSASetServiceA(input_ptr(&q), 0, 0), 0);
        addr.remote_addr.lp_sockaddr.add(3).write(81);
        assert_eq!(WSASetServiceA(input_ptr(&q), 0, SERVICE_MULTIPLE), 0);
        assert_eq!(WSASetServiceA(input_ptr(&q), 0, SERVICE_MULTIPLE), 0);
        bytes.fill(0);
        addr.remote_addr.lp_sockaddr.add(3).write(82);
        assert_eq!(WSASetServiceA(input_ptr(&q), 2, SERVICE_MULTIPLE), -1);
        assert_eq!(WSAGetLastError() as u32, WSASERVICE_NOT_FOUND);

        let mut search = query(&id);
        search.name = c"ALPHA".as_ptr().cast();
        search.protocols = &[2, 6];
        search.protocol_count = 1;
        search.version = &[8, 1];
        let mut handle = null_mut();
        assert_eq!(
            WSALookupServiceBeginA(input_ptr(&search), LUP_RETURN_ALL, &mut handle),
            0
        );
        assert!(!handle.is_null());

        addr.remote_addr.lp_sockaddr.add(3).write(81);
        assert_eq!(WSASetServiceA(input_ptr(&q), 1, SERVICE_MULTIPLE), 0);
        assert_eq!(
            catalog::snapshot(10, Some(id), "alpha", "")[0]
                .addresses
                .len(),
            1
        );
        assert_eq!(WSASetServiceA(input_ptr(&q), 1, 0), 0);
        assert!(catalog::snapshot(10, Some(id), "alpha", "").is_empty());
        assert_eq!(WSARemoveServiceClass(&id), -1);
        assert_eq!(WSAGetLastError(), 10059);
        assert_eq!(WSASetServiceA(input_ptr(&q), 2, 0), 0);
        assert_eq!(WSARemoveServiceClass(&id), 0);

        let mut out = [0x67u8; 514];
        let dst = out.as_mut_ptr().add(1);
        let mut len_buf = [0x7eu8; 6];
        let len = len_buf.as_mut_ptr().add(1).cast::<u32>();
        len.write_unaligned(1);
        assert_eq!(WSALookupServiceNextW(handle, 0, len, dst), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        let bytes = len.read_unaligned() as usize;
        assert!(bytes > 200 && bytes <= 512);
        assert_eq!(out, [0x67; 514]);
        assert_eq!(WSALookupServiceNextW(handle, 0, len, dst), 0);
        assert_eq!(
            (out[0], out[bytes + 1], len_buf[0], len_buf[5]),
            (0x67, 0x67, 0x7e, 0x7e)
        );
        let got = dst.cast::<Query>().read_unaligned();
        let region = &out[1..=bytes];
        check_member(got.addresses.add(1), region);
        check_member(got.blob, region);
        assert_eq!(got.size, 120);
        assert_eq!(got.id.read_unaligned(), id);
        assert_eq!(got.provider.read_unaligned().to_bytes(), TCPIP);
        assert_eq!(got.version.read_unaligned(), [9, 0]);
        assert_eq!(read_wide_z(got.name.cast(), 16), "alpha");
        assert_eq!(read_wide_z(got.comment.cast(), 16), "local");
        assert_eq!(got.count, 2);
        for i in 0..2 {
            let addr = got.addresses.add(i).read_unaligned();
            check_member(addr.remote_addr.lp_sockaddr.cast::<[u8; 16]>(), region);
            assert_eq!(addr.remote_addr.lp_sockaddr.add(3).read(), (80 + i) as u8);
            assert_eq!((addr.i_socket_type, addr.i_protocol), (1, 6));
        }
        let blob = got.blob.read_unaligned();
        check_member(blob.p_blob_data.cast::<[u8; 3]>(), region);
        assert_eq!(blob.cb_size, 3);
        assert_eq!(
            blob.p_blob_data.cast::<[u8; 3]>().read_unaligned(),
            [7, 9, 11]
        );
        assert_eq!(WSALookupServiceNextW(handle, 0, len, dst), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_E_NO_MORE);
        assert_eq!(WSALookupServiceEnd(handle), 0);
        assert_eq!(WSALookupServiceEnd(handle), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_INVALID_HANDLE);
        assert_eq!(WSALookupServiceNextW(handle, 0, len, dst), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_INVALID_HANDLE);
    }
}

#[test]
fn flush_previous_only_skips_a_failed_result_and_next_cannot_expand_fields() {
    unsafe {
        let _session = session();
        let id = guid("459231f1-c28c-4a5a-a816-bfc37e2ef353");
        let names = [c"one", c"two", c"three"];
        let mut q = query(&id);
        q.comment = c"hidden".as_ptr().cast();
        for name in names {
            q.name = name.as_ptr().cast();
            assert_eq!(WSASetServiceA(input_ptr(&q), 0, 0), 0);
        }
        let mut handle = null_mut();
        let flags = LUP_RETURN_NAME | LUP_RETURN_TYPE;
        assert_eq!(
            WSALookupServiceBeginW(input_ptr(&query(&id)), flags, &mut handle),
            0
        );
        let mut out = [0u8; 208];
        let p = out.as_mut_ptr();
        let mut len = 0;
        assert_eq!(WSALookupServiceNextA(handle, 0, &mut len, null_mut()), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        len = 208;
        assert_eq!(
            WSALookupServiceNextA(handle, LUP_RETURN_NAME | LUP_FLUSHPREVIOUS, &mut len, p),
            0
        );
        let second = p.cast::<Query>().read_unaligned();
        assert_eq!(read_ansi_z(second.name, 16), "two");
        assert!(second.id.is_null() && second.comment.is_null());
        len = 208;
        assert_eq!(
            WSALookupServiceNextA(handle, LUP_RETURN_ALL | LUP_FLUSHPREVIOUS, &mut len, p),
            0
        );
        let third = p.cast::<Query>().read_unaligned();
        assert_eq!(read_ansi_z(third.name, 16), "three");
        assert_eq!(third.id.read_unaligned(), id);
        assert!(third.comment.is_null());
        assert_eq!(WSALookupServiceEnd(handle), 0);
        for name in names {
            q.name = name.as_ptr().cast();
            assert_eq!(WSASetServiceA(input_ptr(&q), 2, 0), 0);
        }
    }
}

#[test]
fn numeric_query_restrictions_and_invalid_provider_leave_handle_intact() {
    unsafe {
        let _session = session();
        let id = guid("000a0035-0000-0000-c000-000000000046");
        let mut q = query(&id);
        q.name = c"192.0.2.7".as_ptr().cast();
        q.namespace = NS_DNS;
        q.protocol_count = 1;
        q.protocols = &[23, 17];
        let sentinel = 0xaabb_0123usize as HANDLE;
        let mut handle = sentinel;
        assert_eq!(WSALookupServiceBeginA(null(), 0, &mut handle), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        assert_eq!(WSALookupServiceBeginA(input_ptr(&q), 0, null_mut()), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        assert_eq!(WSALookupServiceEnd(null_mut()), -1);
        assert_eq!(WSAGetLastError() as u32, WSA_INVALID_HANDLE);
        assert_eq!(WSASetServiceA(input_ptr(&q), 0, 0), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEOPNOTSUPP);
        assert_eq!(
            WSALookupServiceBeginA(input_ptr(&q), LUP_RETURN_ALL, &mut handle),
            -1
        );
        assert_eq!(WSAGetLastError() as u32, WSANO_DATA);
        q.protocols = &[2, 17];
        q.provider = &id;
        assert_eq!(WSALookupServiceBeginA(input_ptr(&q), 0, &mut handle), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEINVAL);
        q.provider = null();
        q.size = 0;
        assert_eq!(WSALookupServiceBeginA(input_ptr(&q), 0, &mut handle), -1);
        assert_eq!(WSAGetLastError() as u32, WSAEINVAL);
        assert_eq!(handle, sentinel);
        q.size = 120;
        assert_eq!(
            WSALookupServiceBeginA(input_ptr(&q), LUP_RETURN_ADDR, &mut handle),
            0
        );
        let mut out = [0u8; 256];
        let mut len = 256;
        assert_eq!(
            WSALookupServiceNextA(handle, 0, &mut len, out.as_mut_ptr()),
            0
        );
        let got = out.as_ptr().cast::<Query>().read_unaligned();
        assert_eq!(got.count, 1);
        let addr = got.addresses.read_unaligned();
        assert_eq!((addr.i_socket_type, addr.i_protocol), (2, 17));
        assert_eq!(
            addr.remote_addr
                .lp_sockaddr
                .cast::<[u8; 8]>()
                .read_unaligned(),
            [2, 0, 0, 53, 192, 0, 2, 7]
        );
        assert_eq!(WSALookupServiceEnd(handle), 0);
    }
}
