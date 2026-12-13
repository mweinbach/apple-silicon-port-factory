//! Local address lists for IP_ADAPTER_ADDRESSES_LH. Packing and route selection
//! adapted from Wine 12.0-rc2 dlls/iphlpapi/iphlpapi_main.c and include/iptypes.h.
//! Copyright (C) 2003, 2006 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::{
    dnsapi,
    nsi::{self, LocalRoute},
};
use std::cmp::Reverse;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const GAA_FLAG_SKIP_ANYCAST: u32 = 0x02;
const GAA_FLAG_SKIP_DNS_SERVER: u32 = 0x08;
const GAA_FLAG_INCLUDE_PREFIX: u32 = 0x10;
const GAA_FLAG_INCLUDE_GATEWAYS: u32 = 0x80;

fn network(address: IpAddr, width: u8) -> Option<IpAddr> {
    Some(match address {
        IpAddr::V4(ip) if width <= 32 => {
            let mask = u32::MAX.checked_shl(32 - u32::from(width)).unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from(u32::from(ip) & mask))
        }
        IpAddr::V6(ip) if width <= 128 => {
            let mask = u128::MAX.checked_shl(128 - u32::from(width)).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(u128::from(ip) & mask))
        }
        _ => return None,
    })
}

fn family_matches(family: u16, ip: IpAddr) -> bool {
    family == WIN_AF_UNSPEC
        || family
            == if ip.is_ipv4() {
                WIN_AF_INET
            } else {
                WIN_AF_INET6
            }
}

fn scope_id(ip: IpAddr, index: u32) -> u32 {
    match ip {
        IpAddr::V6(ip) if ip.is_unicast_link_local() => index,
        _ => 0,
    }
}

// Directly connected prefixes remain observable through getifaddrs if Darwin
// denies the routing dump. They cannot tell us about off-link gateways.
fn on_link_routes(interfaces: &[HostInterface], family: u16) -> Vec<LocalRoute> {
    let mut routes = Vec::new();
    for iface in interfaces {
        let mut add = |prefix: IpAddr, width| {
            routes.push(LocalRoute {
                luid: iface.luid(),
                index: iface.index,
                prefix,
                width,
                next_hop: if prefix.is_ipv4() {
                    Ipv4Addr::UNSPECIFIED.into()
                } else {
                    Ipv6Addr::UNSPECIFIED.into()
                },
                metric: 0, // Only prefix length breaks ties for these directly connected links.
            });
        };
        if family != WIN_AF_INET6 {
            for ip in &iface.ipv4 {
                if let Some(prefix) = ip.subnet() {
                    add(prefix.into(), ip.prefix_len);
                }
            }
        }
        if family != WIN_AF_INET {
            for ip in &iface.ipv6 {
                if let Some(prefix) = ip.subnet() {
                    add(prefix.into(), ip.prefix_len);
                }
            }
        }
    }
    routes
}

fn routes(
    interfaces: &[HostInterface],
    family: u16,
    gateways: bool,
    result: Result<Vec<LocalRoute>, u32>,
) -> Result<Vec<LocalRoute>, u32> {
    match result {
        Err(err::ERROR_ACCESS_DENIED | err::ERROR_NOT_SUPPORTED) if !gateways => {
            Ok(on_link_routes(interfaces, family))
        }
        result => result,
    }
}

// A global resolv.conf cannot describe split DNS. Associate a server only with
// a unique best active route, never with loopback or every interface.
fn server_interface(
    interfaces: &[HostInterface],
    routes: &[LocalRoute],
    ip: IpAddr,
) -> Option<u64> {
    if ip.is_unspecified() || ip.is_multicast() || ip.is_loopback() {
        return None;
    }
    let mut best = None;
    let mut winner = None;
    for route in routes {
        if network(ip, route.width) != Some(route.prefix) {
            continue;
        }
        if !interfaces.iter().any(|iface| {
            iface.luid() == route.luid
                && iface.connected()
                && !iface.is_loopback()
                && if ip.is_ipv4() {
                    !iface.ipv4.is_empty()
                } else {
                    !iface.ipv6.is_empty()
                }
        }) {
            continue;
        }
        let rank = (Reverse(route.width), route.metric);
        if best.is_none_or(|prev| rank < prev) {
            best = Some(rank);
            winner = Some(route.luid);
        } else if best == Some(rank) && winner != Some(route.luid) {
            winner = None;
        }
    }
    winner
}

#[derive(Default)]
pub(super) struct Metadata {
    routes: Vec<LocalRoute>,
    servers: Vec<(u64, IpAddr)>,
    anycast: Vec<(u64, [u8; 16])>,
}

impl Metadata {
    pub(super) fn load(interfaces: &[HostInterface], family: u16, flags: u32) -> Result<Self, u32> {
        let mut result = Self::default();
        let mut servers = Vec::new();
        if flags & GAA_FLAG_SKIP_DNS_SERVER == 0 {
            let cfg = dnsapi::parse_resolv_conf();
            if family != WIN_AF_INET6 {
                servers.extend(cfg.servers_v4.into_iter().map(IpAddr::from));
            }
            if family != WIN_AF_INET {
                servers.extend(cfg.servers_v6.into_iter().map(IpAddr::from));
            }
        }
        let gateways = flags & GAA_FLAG_INCLUDE_GATEWAYS != 0;
        if gateways || flags & GAA_FLAG_INCLUDE_PREFIX != 0 || !servers.is_empty() {
            result.routes = routes(
                interfaces,
                family,
                gateways,
                nsi::local_routes(interfaces, family),
            )?;
        }
        for ip in servers {
            if let Some(luid) = server_interface(interfaces, &result.routes, ip) {
                result.servers.push((luid, ip));
            }
        }
        #[cfg(target_os = "macos")]
        if family != WIN_AF_INET
            && (flags & GAA_FLAG_SKIP_ANYCAST == 0 || flags & GAA_FLAG_SKIP_UNICAST == 0)
            && interfaces.iter().any(|iface| !iface.ipv6.is_empty())
        {
            result.anycast = netio::adapter_anycast(interfaces)?;
        }
        Ok(result)
    }

    pub(super) fn addresses(&self, iface: &HostInterface, family: u16, flags: u32) -> AddressList {
        let luid = iface.luid();
        let mut nodes = Vec::new();
        if family != WIN_AF_INET6 && flags & GAA_FLAG_SKIP_UNICAST == 0 {
            for ip in &iface.ipv4 {
                nodes.push(Node::new(Kind::Unicast, ip.addr.into(), 0, ip.prefix_len));
            }
        }
        if family != WIN_AF_INET {
            for ip in &iface.ipv6 {
                let (kind, skip) = if self.anycast.contains(&(luid, ip.addr)) {
                    (Kind::Anycast, GAA_FLAG_SKIP_ANYCAST)
                } else {
                    (Kind::Unicast, GAA_FLAG_SKIP_UNICAST)
                };
                if flags & skip == 0 {
                    nodes.push(Node::new(kind, ip.addr.into(), ip.scope_id, ip.prefix_len));
                }
            }
        }
        if flags & GAA_FLAG_SKIP_DNS_SERVER == 0 {
            for &(server_luid, ip) in &self.servers {
                if server_luid == luid && family_matches(family, ip) {
                    nodes.push(Node::new(Kind::Dns, ip, scope_id(ip, iface.index), 0));
                }
            }
        }
        for route in &self.routes {
            if route.luid != luid || !family_matches(family, route.prefix) {
                continue;
            }
            let node = if route.next_hop.is_unspecified() {
                if flags & GAA_FLAG_INCLUDE_PREFIX == 0 {
                    continue;
                }
                let Some(ip) = network(route.prefix, route.width) else {
                    continue;
                };
                Node::new(Kind::Prefix, ip, scope_id(ip, iface.index), route.width)
            } else {
                if flags & GAA_FLAG_INCLUDE_GATEWAYS == 0 {
                    continue;
                }
                let ip = route.next_hop;
                Node::new(Kind::Gateway, ip, scope_id(ip, iface.index), 0)
            };
            if !nodes.contains(&node) {
                nodes.push(node);
            }
        }
        AddressList(nodes)
    }
}

pub(super) fn adapter_servers(index: u32) -> Result<Vec<[u8; 4]>, u32> {
    let interfaces = try_enumerate_host_interfaces()?;
    let iface = interfaces
        .iter()
        .find(|iface| iface.index == index)
        .ok_or(ERROR_NO_DATA)?;
    if iface.is_loopback() || !iface.connected() || iface.ipv4.is_empty() {
        return Ok(Vec::new());
    }
    let info = Metadata::load(&interfaces, WIN_AF_INET, 0)?;
    Ok(info
        .servers
        .into_iter()
        .filter_map(|(luid, ip)| match ip {
            IpAddr::V4(ip) if luid == iface.luid() => Some(ip.octets()),
            _ => None,
        })
        .collect())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Unicast,
    Anycast,
    Dns,
    Prefix,
    Gateway,
}

impl Kind {
    fn first(self) -> usize {
        match self {
            Self::Unicast => 0x18,
            Self::Anycast => 0x20,
            Self::Dns => 0x30,
            Self::Prefix => 0xb0,
            Self::Gateway => 0xd0,
        }
    }

    fn bytes(self) -> usize {
        match self {
            Self::Unicast => IP_ADAPTER_UNICAST_ADDRESS_LH_SIZE,
            Self::Prefix => 40,
            _ => 32,
        }
    }
}

#[derive(PartialEq, Eq)]
struct Node {
    kind: Kind,
    address: IpAddr,
    scope: u32,
    prefix: u8,
}

impl Node {
    fn new(kind: Kind, address: IpAddr, scope: u32, prefix: u8) -> Self {
        Self {
            kind,
            address,
            scope,
            prefix,
        }
    }

    fn sockaddr_len(&self) -> usize {
        if self.address.is_ipv4() {
            16
        } else {
            28
        }
    }

    fn bytes(&self) -> usize {
        self.kind.bytes() + align_up(self.sockaddr_len(), 8)
    }

    // All of these Win64 nodes begin with the same length, flags, next pointer
    // and SOCKET_ADDRESS. The outer buffer has already been cleared.
    unsafe fn write(&self, ptr: *mut u8) {
        let header = self.kind.bytes();
        let sa = ptr.add(header);
        ptr.cast::<u32>().write_unaligned(header as u32);
        ptr.add(16).cast::<*mut u8>().write_unaligned(sa);
        ptr.add(24)
            .cast::<i32>()
            .write_unaligned(self.sockaddr_len() as i32);
        match self.address {
            IpAddr::V4(ip) => {
                sa.cast::<u16>().write_unaligned(WIN_AF_INET);
                sa.add(4).cast::<[u8; 4]>().write_unaligned(ip.octets());
            }
            IpAddr::V6(ip) => {
                sa.cast::<u16>().write_unaligned(WIN_AF_INET6);
                sa.add(8).cast::<[u8; 16]>().write_unaligned(ip.octets());
                sa.add(24).cast::<u32>().write_unaligned(self.scope);
            }
        }
        match self.kind {
            Kind::Unicast => {
                ptr.add(4).cast::<u32>().write_unaligned(1); // DNS eligible
                ptr.add(32).cast::<u32>().write_unaligned(1); // Manual prefix
                ptr.add(36).cast::<u32>().write_unaligned(1); // Manual suffix
                ptr.add(40).cast::<u32>().write_unaligned(4); // Preferred DAD
                for offset in [44, 48, 52] {
                    ptr.add(offset).cast::<u32>().write_unaligned(u32::MAX);
                }
                ptr.add(56).write(self.prefix);
            }
            Kind::Prefix => ptr
                .add(32)
                .cast::<u32>()
                .write_unaligned(u32::from(self.prefix)),
            _ => {}
        }
    }
}

pub(super) struct AddressList(Vec<Node>);

impl AddressList {
    pub(super) fn bytes(&self) -> Option<usize> {
        self.0
            .iter()
            .try_fold(0usize, |n, node| n.checked_add(node.bytes()))
    }

    pub(super) unsafe fn write(&self, iface: *mut u8, mut ptr: *mut u8) {
        let mut tails = [
            Kind::Unicast,
            Kind::Anycast,
            Kind::Dns,
            Kind::Prefix,
            Kind::Gateway,
        ]
        .map(|kind| iface.add(kind.first()).cast::<*mut u8>());
        for node in &self.0 {
            let tail = &mut tails[node.kind as usize];
            tail.write_unaligned(ptr);
            node.write(ptr);
            *tail = ptr.add(8).cast::<*mut u8>();
            ptr = ptr.add(node.bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::nsi::interfaces::{HostIpv4, HostIpv6};
    use std::ptr::null_mut;

    fn fixture(index: u32) -> HostInterface {
        HostInterface {
            name: format!("test{index}"),
            index,
            flags: (libc::IFF_UP | libc::IFF_RUNNING) as u32,
            mac: [0; 32],
            mac_len: 0,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            mtu: 1500,
            speed: 10_000_000_000,
            counters: [0; 18],
            ipv4: vec![HostIpv4 {
                addr: [192, 0, 2, 42],
                mask: [255, 255, 255, 0],
                prefix_len: 24,
            }],
            ipv6: vec![HostIpv6 {
                addr: "2001:db8::a".parse::<Ipv6Addr>().unwrap().octets(),
                scope_id: 0,
                prefix_len: 64,
                contiguous_mask: true,
            }],
        }
    }

    #[test]
    fn resolvers_require_unique_routes_and_unavailable_gateways_return_errors() {
        let mut interfaces = [fixture(7), fixture(8)];
        let denied = err::ERROR_ACCESS_DENIED;
        assert_eq!(
            routes(&interfaces, WIN_AF_INET, true, Err(denied)).err(),
            Some(denied)
        );
        assert_eq!(
            routes(&interfaces, WIN_AF_INET6, false, Err(8)).err(),
            Some(8)
        );
        let mut local = routes(&interfaces, WIN_AF_UNSPEC, false, Err(denied)).unwrap();
        assert_eq!(local.len(), 4);
        assert_eq!(local[0].prefix, IpAddr::from([192, 0, 2, 0]));
        assert_eq!(local[1].prefix, "2001:db8::".parse::<IpAddr>().unwrap());
        let dns = IpAddr::from([192, 0, 2, 53]);
        assert_eq!(server_interface(&interfaces, &local, dns), None);
        local[2].metric = 2;
        assert_eq!(
            server_interface(&interfaces, &local, dns),
            Some(interfaces[0].luid())
        );
        local[2].prefix = dns;
        local[2].width = 32;
        assert_eq!(
            server_interface(&interfaces, &local, dns),
            Some(interfaces[1].luid())
        );
        interfaces[1].flags = 0;
        assert_eq!(
            server_interface(&interfaces, &local, dns),
            Some(interfaces[0].luid())
        );
        interfaces[0].if_type = IF_TYPE_SOFTWARE_LOOPBACK;
        assert_eq!(server_interface(&interfaces, &local, dns), None);
        interfaces[1].flags = (libc::IFF_UP | libc::IFF_RUNNING) as u32;
        local[2].prefix = Ipv4Addr::UNSPECIFIED.into();
        local[2].width = 0;
        assert_eq!(
            server_interface(&interfaces, &local, Ipv4Addr::LOCALHOST.into()),
            None
        );
        assert_eq!(
            server_interface(&interfaces, &local, dns),
            Some(interfaces[1].luid())
        );
        interfaces[1].ipv4[0].mask = [255, 0, 255, 0];
        interfaces[1].ipv6[0].contiguous_mask = false;
        assert!(on_link_routes(&interfaces[1..], WIN_AF_UNSPEC).is_empty());
    }

    unsafe fn ptr(row: *mut u8, offset: usize) -> *mut u8 {
        row.add(offset).cast::<*mut u8>().read_unaligned()
    }

    unsafe fn field(row: *mut u8, offset: usize) -> u32 {
        row.add(offset).cast::<u32>().read_unaligned()
    }

    #[test]
    fn adapter_lists_pack_separate_unaligned_chains_with_correct_sockaddr_lengths() {
        let interfaces = [fixture(7)];
        let iface = &interfaces[0];
        let luid = iface.luid();
        let mut routes = on_link_routes(&interfaces, WIN_AF_UNSPEC);
        let gateway = LocalRoute {
            luid,
            index: iface.index,
            prefix: Ipv6Addr::UNSPECIFIED.into(),
            width: 0,
            next_hop: "fe80::1".parse().unwrap(),
            metric: 10,
        };
        routes.extend([gateway, gateway]);
        let meta = Metadata {
            routes,
            servers: vec![
                (luid, [192, 0, 2, 53].into()),
                (luid, "2001:db8::53".parse().unwrap()),
            ],
            anycast: vec![(luid, iface.ipv6[0].addr)],
        };
        let flags = GAA_FLAG_INCLUDE_PREFIX | GAA_FLAG_INCLUDE_GATEWAYS;
        unsafe {
            let mut size_slot = [0xa5u8; 6];
            let size = size_slot.as_mut_ptr().add(1).cast::<u32>();
            let pack = |out: *mut u8, flags| {
                pack_adapter_addresses(&interfaces, &meta, WIN_AF_UNSPEC, flags, out.cast(), size)
            };
            assert_eq!(pack(null_mut(), flags), ERROR_BUFFER_OVERFLOW);
            let needed = size.read_unaligned();
            let mut buf = vec![0xa5; needed as usize + 10];
            let row = buf.as_mut_ptr().add(1);
            size.write_unaligned(needed - 1);
            assert_eq!(pack(row, flags), ERROR_BUFFER_OVERFLOW);
            assert_eq!(size.read_unaligned(), needed);
            assert!(buf.iter().all(|&byte| byte == 0xa5));
            size.write_unaligned(needed + 8);
            assert_eq!(pack(row, flags), ERROR_SUCCESS);
            assert_eq!(size.read_unaligned(), needed + 8);
            assert_eq!((buf[0], size_slot[0], size_slot[5]), (0xa5, 0xa5, 0xa5));
            assert!(buf[needed as usize + 1..].iter().all(|&b| b == 0xa5));
            assert_eq!(field(row, 4), 7);
            assert_eq!(row.add(184).cast::<u64>().read_unaligned(), iface.speed);
            assert_eq!(row.add(192).cast::<u64>().read_unaligned(), iface.speed);
            assert_eq!(
                row.add(252).cast::<GUID>().read_unaligned(),
                nsi::network_guid(&iface.name, 7)
            );
            assert!(ptr(row, 8).is_null());
            for (first, header, families) in [
                (24, 64, &[WIN_AF_INET][..]),
                (32, 32, &[WIN_AF_INET6][..]),
                (48, 32, &[WIN_AF_INET, WIN_AF_INET6][..]),
                (176, 40, &[WIN_AF_INET, WIN_AF_INET6][..]),
                (208, 32, &[WIN_AF_INET6][..]),
            ] {
                let mut current = ptr(row, first);
                for &family in families {
                    assert!(!current.is_null());
                    assert!(current as usize >= row as usize + IP_ADAPTER_ADDRESSES_LH_SIZE);
                    assert!(current as usize + header <= row as usize + needed as usize);
                    assert_eq!(field(current, 0), header as u32);
                    let sa = ptr(current, 16);
                    assert_eq!(sa, current.add(header));
                    let v4 = family == WIN_AF_INET;
                    let bytes = if v4 { 16 } else { 28 };
                    assert_eq!(field(current, 24), bytes);
                    assert!(sa as usize + bytes as usize <= row as usize + needed as usize);
                    assert_eq!(sa.cast::<u16>().read_unaligned(), family);
                    if first == 176 {
                        assert_eq!(field(current, 32), if v4 { 24 } else { 64 });
                        assert_eq!(*sa.add(if v4 { 7 } else { 23 }), 0);
                    } else if first == 208 {
                        assert_eq!(field(sa, 24), 7);
                        assert_eq!(*sa.add(23), 1);
                    } else if first == 24 {
                        assert_eq!(*current.add(56), 24);
                    } else if first == 48 {
                        assert_eq!(*sa.add(if v4 { 7 } else { 23 }), if v4 { 53 } else { 0x53 });
                    }
                    current = ptr(current, 8);
                }
                assert!(current.is_null());
            }
            let skip = GAA_FLAG_SKIP_UNICAST
                | GAA_FLAG_SKIP_ANYCAST
                | GAA_FLAG_SKIP_DNS_SERVER
                | GAA_FLAG_SKIP_FRIENDLY_NAME;
            assert_eq!(pack(row, skip), ERROR_SUCCESS);
            for field in [24, 32, 40, 48, 72, 176, 208] {
                assert!(ptr(row, field).is_null());
            }
            assert!(!ptr(row, 64).is_null());
        }
    }

    #[test]
    fn ipv4_filter_keeps_other_interfaces_only_when_requested() {
        let mut iface = fixture(3);
        iface.ipv4.clear();
        let interfaces = [iface];
        let meta = Metadata::default();
        unsafe {
            let mut size = 0;
            let pack = |flags, size: *mut u32| {
                pack_adapter_addresses(&interfaces, &meta, WIN_AF_INET, flags, null_mut(), size)
            };
            assert_eq!(pack(0, &mut size), ERROR_NO_DATA);
            assert_eq!(size, 0);
            assert_eq!(
                pack(GAA_FLAG_INCLUDE_ALL_INTERFACES, &mut size),
                ERROR_BUFFER_OVERFLOW
            );
            assert!(size >= IP_ADAPTER_ADDRESSES_LH_SIZE as u32);
            let saved = size;
            assert_eq!(
                GetAdaptersAddresses(0x10002, 0, null_mut(), null_mut(), &mut size),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(size, saved);
            // A live query reads local address flags but never binds or transmits.
            assert_eq!(
                GetAdaptersAddresses(
                    0,
                    GAA_FLAG_SKIP_DNS_SERVER,
                    null_mut(),
                    null_mut(),
                    &mut size
                ),
                ERROR_BUFFER_OVERFLOW
            );
            assert!(size >= IP_ADAPTER_ADDRESSES_LH_SIZE as u32);
        }
    }
}
