use super::*;
use crate::misc::ws2_32::{WSACleanup, WSAGetLastError, WSAStartup};
use crate::strings::read_wide_z;
use std::ptr::{null, null_mut};

fn adapter(name: &str, suffix: u8) -> NetworkLocationAdapter {
    NetworkLocationAdapter {
        name: name.to_owned(),
        if_type: 6,
        speed: 100_000_000,
        networks: vec![
            (IpAddr::from([192, 0, 2, suffix]), 24),
            (IpAddr::from([192, 0, 2, suffix + 1]), 24),
            ("2001:db8:f::d".parse().unwrap(), 64),
        ],
    }
}

fn both() -> Filter {
    Filter {
        name: String::new(),
        ipv4: true,
        ipv6: true,
    }
}

#[test]
fn locations_use_subnet_identity_and_variable_interface_blobs() {
    let members = [adapter("net1", 4), adapter("en0", 1)];
    let snapshot = both().snapshot(&members);
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.contains_key("2001:db8:f::/64"));
    let network = &snapshot["192.0.2.0/24"];
    let bytes = network.blob.as_ref().unwrap();
    let word = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    assert_eq!((word(0), word(4), word(8)), (NLA_INTERFACE, 24, 24));
    assert_eq!((word(12), word(16)), (6, 100_000_000));
    assert_eq!(&bytes[20..24], b"en0\0");
    assert_eq!((word(24), word(28), word(32)), (NLA_INTERFACE, 28, 28));
    assert_eq!(&bytes[44..49], b"net1\0");
    assert_eq!((word(52), word(56), word(60)), (NLA_CONNECTIVITY, 20, 0));
    assert_eq!(
        (word(64), word(68)),
        (NLA_NETWORK_UNKNOWN, NLA_INTERNET_UNKNOWN)
    );
    assert_eq!(bytes.len(), 72);
    assert_eq!(
        subnet(IpAddr::from([203, 0, 113, 77]), 0).as_deref(),
        Some("0.0.0.0/0")
    );
    assert_eq!(subnet(IpAddr::from([203, 0, 113, 77]), 33), None);
    let selected = Filter {
        name: "2001:DB8:f::/64".to_owned(),
        ..both()
    }
    .snapshot(&members);
    assert_eq!(selected.len(), 1);
    assert!(selected.contains_key("2001:db8:f::/64"));
}

#[test]
fn network_changes_compare_logical_snapshots_and_keep_prior_deletions() {
    let initial = [adapter("en1", 3)];
    let mut locations = Locations {
        filter: both(),
        previous: both().snapshot(&initial),
        pending: None,
        watch: None,
        subscribed: true,
        exclusive: true,
    };
    locations.observe(&[adapter("en1", 8)]);
    assert!(!locations.stale());
    let mut next = adapter("en2", 8);
    next.networks[2] = ("2001:db8:1::a".parse().unwrap(), 64);
    locations.observe(&[next]);
    assert!(locations.stale());
    locations.observe(&[]);
    let delta = locations.changes().unwrap();
    assert_eq!(delta.len(), 3);
    assert_eq!(delta[0].0.name, "192.0.2.0/24");
    assert_eq!(delta[0].1, RESULT_IS_CHANGED);
    assert_eq!(delta[1].0.name, "2001:db8:1::/64");
    assert_eq!(delta[1].1, RESULT_IS_ADDED);
    assert_eq!(delta[2].0.name, "2001:db8:f::/64");
    assert_eq!(delta[2].1, RESULT_IS_DELETED);
    assert!(!locations.stale());
    locations.observe(&[]);
    assert!(locations
        .changes()
        .unwrap()
        .iter()
        .all(|r| r.1 == RESULT_IS_DELETED));
}

#[test]
fn location_cursor_publishes_delta_after_a_set_delimiter_and_short_retry() {
    unsafe {
        let mut data = [0; 408];
        assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
        let mut locations = Locations {
            filter: both(),
            previous: Snapshot::new(),
            pending: None,
            watch: None,
            subscribed: true,
            exclusive: true,
        };
        locations.observe(&[adapter("net", 42)]);
        let handle = QUERIES.insert(Cursor {
            changes: notify::Changes::begin(NS_NLA, Some(locations)),
            entries: Vec::new(),
            delimited: false,
            index: 0,
            flags: LUP_RETURN_ALL,
            short: false,
        }) as HANDLE;
        let mut bytes = [0xa5u8; 384];
        let out = bytes.as_mut_ptr().add(1);
        let mut len = 0;
        assert_eq!(
            WSALookupServiceNextW(handle, 0, &mut len, null_mut()),
            SOCKET_ERROR
        );
        assert_eq!(WSAGetLastError() as u32, WSA_E_NO_MORE);
        assert_eq!(
            WSALookupServiceNextW(handle, 0, &mut len, null_mut()),
            SOCKET_ERROR
        );
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        assert!((120..382).contains(&len));
        assert_eq!(WSALookupServiceNextW(handle, 0, &mut len, out), 0);
        assert_eq!(bytes[0], 0xa5);
        assert_eq!(bytes[len as usize + 1], 0xa5);
        let row = out.cast::<Query>().read_unaligned();
        assert_eq!(row.namespace, NS_NLA);
        assert_eq!(row.flags, RESULT_IS_ADDED);
        assert_eq!(row.id.read_unaligned(), CLASS);
        assert_eq!(row.provider.read_unaligned().to_bytes(), NLA);
        assert_eq!(read_wide_z(row.name.cast(), 32), "192.0.2.0/24");
        let blob = row.blob.read_unaligned();
        assert_eq!(blob.cb_size, 44);
        assert_eq!(
            blob.p_blob_data.cast::<u32>().read_unaligned(),
            NLA_INTERFACE
        );
        assert!(row.addresses.is_null());
        assert_eq!(WSALookupServiceEnd(handle), 0);
        assert_eq!(WSACleanup(), 0);
    }
}

#[test]
fn location_restrictions_reject_wrong_classes_non_ip_and_storage() {
    unsafe {
        let mut data = [0; 408];
        assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
        let invalid = Guid::ZERO;
        let provider = Guid::from_bytes(NLA);
        let mut q = Query {
            size: size_of::<Query>() as u32,
            namespace: NS_NLA,
            id: &invalid,
            provider: &provider,
            ..std::mem::zeroed()
        };
        let sentinel = 0xabcdusize as HANDLE;
        let mut handle = sentinel;
        let raw = std::ptr::addr_of!(q).cast();
        assert_eq!(
            WSALookupServiceBeginA(raw, LUP_RETURN_ALL, &mut handle),
            SOCKET_ERROR
        );
        assert_eq!(WSAGetLastError() as u32, WSASERVICE_NOT_FOUND);
        q.id = &CLASS;
        q.protocols = &[17, 6];
        q.protocol_count = 1;
        assert_eq!(
            WSALookupServiceBeginA(std::ptr::from_ref(&q).cast(), LUP_RETURN_ALL, &mut handle),
            SOCKET_ERROR
        );
        assert_eq!(WSAGetLastError() as u32, WSAEINVAL);
        q.protocols = null();
        assert_eq!(
            WSALookupServiceBeginA(std::ptr::from_ref(&q).cast(), LUP_RETURN_ALL, &mut handle),
            SOCKET_ERROR
        );
        assert_eq!(WSAGetLastError() as u32, WSAEFAULT);
        assert_eq!(handle, sentinel);
        q.name = b"192.0.2.0/24\0".as_ptr();
        assert_eq!(
            WSASetServiceA(std::ptr::from_ref(&q).cast(), 0, 0),
            SOCKET_ERROR
        );
        assert_eq!(WSAGetLastError() as u32, WSAEOPNOTSUPP);
        assert_eq!(WSACleanup(), 0);
    }
}
