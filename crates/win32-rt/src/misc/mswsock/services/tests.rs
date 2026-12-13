use super::*;
use crate::strings::read_wide_z;
use std::ptr::{null, null_mut};

#[test]
fn deferred_registration_packs_only_selected_fields_and_owns_the_payload() {
    unsafe {
        let mut id = svcid_udp(9007);
        let mut socket = [0u8; 16];
        socket[..8].copy_from_slice(&[2, 0, 0x23, 0x2f, 192, 0, 2, 67]);
        let mut blob = [8, 9, 10];
        let mut addresses = ServiceAddresses {
            dw_address_count: 1,
            addresses: [ServiceAddress {
                dw_address_type: 2,
                dw_address_flags: 2,
                dw_address_length: 16,
                dw_principal_length: 0,
                lp_address: socket.as_mut_ptr(),
                lp_principal: null_mut(),
            }],
        };
        let input = ServiceInfoA {
            lp_service_type: &mut id,
            lp_service_name: c"LocalChannel".as_ptr().cast_mut().cast(),
            lp_comment: c"opaque".as_ptr().cast_mut().cast(),
            lp_service_address: &mut addresses,
            service_specific_info: Blob {
                cb_size: 3,
                p_blob_data: blob.as_mut_ptr(),
            },
            dw_version: 45,
            ..std::mem::zeroed()
        };
        let mut status = 0xdadada;
        assert_eq!(
            SetServiceA(
                0,
                SERVICE_REGISTER,
                SERVICE_FLAG_DEFER,
                &input,
                null_mut(),
                &mut status
            ),
            0
        );
        assert_eq!(status, 0);
        input.service_specific_info.p_blob_data.write(0xe7);
        addresses.addresses[0].lp_address.add(7).write(0xe7);
        let mut out = [0x91u8; 386];
        let dst = out.as_mut_ptr().add(1);
        let mut len = 0;
        let name: Vec<u16> = "localchannel\0".encode_utf16().collect();
        let get = |fields, len: &mut u32| {
            GetServiceW(
                NS_TCPIP_LOCAL,
                &id,
                name.as_ptr(),
                fields,
                dst,
                len,
                null_mut(),
            )
        };
        assert_eq!(get(PROP_ALL, &mut len), 0);
        assert_eq!(WSAGetLastError() as u32, ERROR_SERVICE_NOT_FOUND);
        assert_eq!(
            SetServiceW(0, SERVICE_FLUSH, 0, null(), null_mut(), &mut status),
            0
        );
        assert_eq!(
            SetServiceA(0, SERVICE_REGISTER, 0, &input, null_mut(), &mut status),
            -1
        );
        assert_eq!(WSAGetLastError() as u32, ERROR_ALREADY_REGISTERED);

        let mask = PROP_ADDRESSES | PROP_SD;
        assert_eq!(get(mask, &mut len), -1);
        assert_eq!(WSAGetLastError(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(out, [0x91; 386]);
        assert!((160..=384).contains(&len));
        assert_eq!(get(mask, &mut len), 1);
        let result = dst.cast::<NsServiceInfoW>().read_unaligned();
        assert_eq!(result.dw_name_space, NS_TCPIP_LOCAL);
        let info = result.service_info;
        assert_eq!(read_wide_z(info.lp_service_name, 20), "LocalChannel");
        assert!(info.lp_comment.is_null());
        assert_eq!(info.dw_version, 0);
        assert_eq!(info.lp_service_type.read_unaligned(), id);
        let list = info.lp_service_address.read_unaligned();
        assert_eq!(list.dw_address_count, 1);
        assert_eq!(list.addresses[0].dw_address_flags, 2);
        assert_eq!(list.addresses[0].lp_address.add(7).read(), 67);
        assert!(list.addresses[0].lp_principal.is_null());
        assert_eq!(info.service_specific_info.cb_size, 3);
        assert_eq!(
            info.service_specific_info
                .p_blob_data
                .cast::<[u8; 3]>()
                .read_unaligned(),
            [8, 9, 10]
        );
        assert_eq!((out[0], out[1 + len as usize]), (0x91, 0x91));

        len = 384;
        assert_eq!(get(PROP_VERSION | PROP_COMMENT, &mut len), 1);
        let info = dst.cast::<NsServiceInfoW>().read_unaligned().service_info;
        assert_eq!(info.dw_version, 45);
        assert_eq!(read_wide_z(info.lp_comment, 10), "opaque");
        assert!(info.lp_service_address.is_null());
        assert!(info.service_specific_info.p_blob_data.is_null());

        let mut len = 384;
        assert_eq!(
            GetAddressByNameW(
                10,
                &id,
                name.as_ptr(),
                null(),
                0,
                null_mut(),
                dst,
                &mut len,
                null_mut(),
                null_mut()
            ),
            1
        );
        let pair = dst.cast::<CsAddrInfo>().read_unaligned();
        assert_eq!((pair.i_protocol, pair.i_socket_type), (17, 2));
        assert_eq!(pair.remote_addr.lp_sockaddr.add(7).read(), 67);
        assert_eq!(
            SetServiceA(10, SERVICE_DEREGISTER, 0, &input, null_mut(), &mut status),
            0
        );
        assert_eq!(get(PROP_ALL, &mut len), 0);
        assert_eq!(WSAGetLastError() as u32, ERROR_SERVICE_NOT_FOUND);
    }
}

#[test]
fn add_type_reads_absolute_values_for_local_bind_and_validates_blob_bounds() {
    unsafe {
        let mut id = guid("e22eab68-5e89-47cb-a82d-fc54c28e50a5");
        let mut port: u32 = 8180;
        let mut abs = TypeInfo {
            name: c"LocalDocs".as_ptr().cast(),
            count: 1,
            values: [TypeValue {
                namespace: NS_TCPIP_LOCAL,
                kind: 4,
                size: 4,
                name: c"TcpPort".as_ptr().cast(),
                value: std::ptr::from_mut(&mut port).cast(),
            }],
        };
        let mut info = ServiceInfoA {
            lp_service_type: &mut id,
            service_specific_info: Blob {
                cb_size: size_of::<TypeInfo>() as u32 - 1,
                p_blob_data: std::ptr::from_mut(&mut abs).cast(),
            },
            ..std::mem::zeroed()
        };
        let mut status = 0x55ab_4287;
        assert_eq!(
            SetServiceA(0, SERVICE_ADD_TYPE, 0, &info, null_mut(), &mut status),
            -1
        );
        assert_eq!(WSAGetLastError(), WSAEINVAL);
        assert_eq!(status, 0x55ab_4287);
        info.service_specific_info.cb_size += 1;
        assert_eq!(
            SetServiceA(0, SERVICE_ADD_TYPE, 0, &info, null_mut(), &mut status),
            0
        );
        let mut found = Guid::ZERO;
        assert_eq!(GetTypeByNameA(c"localdocs".as_ptr().cast(), &mut found), 0);
        assert_eq!(found, id);
        let mut buf = [0x7d; 194];
        let dst = buf.as_mut_ptr().add(1);
        let mut len = 192;
        // RES_SERVICE ignores the supplied name and places the bind port
        // in LocalAddr. Neither of the two wildcard addresses is contacted.
        let bogus = std::ptr::dangling::<u8>();
        assert_eq!(
            GetAddressByNameA(
                10,
                &found,
                bogus,
                null(),
                4,
                null_mut(),
                dst,
                &mut len,
                null_mut(),
                null_mut()
            ),
            2
        );
        for i in 0..2 {
            let pair = dst.cast::<CsAddrInfo>().add(i).read_unaligned();
            let local = pair.local_addr.lp_sockaddr;
            let remote = pair.remote_addr.lp_sockaddr;
            assert_eq!(pair.i_protocol, 6);
            assert_eq!(
                pair.local_addr.i_sockaddr_length,
                if i == 0 { 16 } else { 28 }
            );
            assert_eq!(
                local.cast::<u16>().read_unaligned(),
                if i == 0 { 2 } else { 23 }
            );
            assert_eq!(
                u16::from_be(local.add(2).cast::<u16>().read_unaligned()),
                8180
            );
            assert_eq!(remote.add(2).cast::<u16>().read_unaligned(), 0);
        }
        assert_eq!((buf[0], buf[len as usize + 1]), (0x7d, 0x7d));
        assert_eq!(
            SetServiceA(0, SERVICE_DELETE_TYPE, 0, &info, null_mut(), &mut status),
            0
        );
        assert_eq!(GetTypeByNameA(c"LocalDocs".as_ptr().cast(), &mut found), -1);
        assert_eq!(WSAGetLastError() as u32, ERROR_SERVICE_DOES_NOT_EXIST);
        assert_eq!(found, id);
    }
}

#[test]
fn wide_alias_length_is_in_characters_and_short_output_is_atomic() {
    unsafe {
        let id = svcid_tcp(443);
        let name: Vec<u16> = "192.0.2.1\0".encode_utf16().collect();
        let mut buf = [0x83u8; 98];
        let mut aliases = [0xacu8; 24];
        let mut alias_len = 10;
        let mut len = 96;
        let alias = aliases.as_mut_ptr().add(1).cast::<u16>();
        let out = buf.as_mut_ptr().add(1);
        let resolve = |len: &mut u32, alias_len: &mut u32, filter| {
            GetAddressByNameW(
                10,
                &id,
                name.as_ptr(),
                filter,
                0,
                null_mut(),
                out,
                len,
                alias,
                alias_len,
            )
        };
        assert_eq!(resolve(&mut len, &mut alias_len, null()), -1);
        assert_eq!(WSAGetLastError(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!((len, alias_len), (72, 11));
        assert_eq!(buf, [0x83; 98]);
        assert_eq!(aliases, [0xac; 24]);
        assert_eq!(resolve(&mut len, &mut alias_len, null()), 1);
        assert_eq!(read_wide_z(alias, 10), "192.0.2.1");
        assert_eq!(alias.add(10).read_unaligned(), 0);
        assert_eq!((aliases[0], aliases[23]), (0xac, 0xac));
        let before = buf;
        assert_eq!(resolve(&mut len, &mut alias_len, [17, 0].as_ptr()), 0);
        assert_eq!(WSAGetLastError(), WSAEAFNOSUPPORT);
        assert_eq!(buf, before);
    }
}

#[test]
fn reserved_address_fields_and_invalid_arrays_are_rejected_before_registration() {
    unsafe {
        let mut id = svcid_tcp(8201);
        let mut p = ServiceAddresses {
            dw_address_count: 1,
            addresses: [ServiceAddress {
                dw_address_type: 2,
                dw_address_flags: 0,
                dw_address_length: 16,
                dw_principal_length: 1,
                lp_address: null_mut(),
                lp_principal: std::ptr::dangling_mut(),
            }],
        };
        let info = ServiceInfoA {
            lp_service_type: &mut id,
            lp_service_name: c"BadAddress".as_ptr().cast_mut().cast(),
            lp_service_address: &mut p,
            ..std::mem::zeroed()
        };
        let mut status = 44;
        assert_eq!(
            SetServiceA(0, SERVICE_REGISTER, 0, &info, null_mut(), &mut status),
            -1
        );
        assert_eq!(WSAGetLastError() as u32, ERROR_INVALID_PARAMETER);
        info.lp_service_address
            .cast::<u32>()
            .write_unaligned(u32::MAX);
        assert_eq!(
            SetServiceA(0, SERVICE_REGISTER, 0, &info, null_mut(), &mut status),
            -1
        );
        assert_eq!(WSAGetLastError(), WSAEFAULT);
        assert_eq!(status, 44);
        assert!(catalog::snapshot(0, Some(id), "BadAddress", "").is_empty());
    }
}
