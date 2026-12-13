//! Shared IPv4 and IPv6 forwarding snapshots. NSI field mapping adapted from
//! Wine 12.0-rc2 dlls/nsiproxy.sys/ip.c and dlls/iphlpapi/iphlpapi_main.c.
//! Copyright (C) 2003, 2006, 2011 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::types::err;
use std::collections::{HashMap, HashSet};

const RTM_GET: u8 = 4;
const RTF_MULTICAST: i32 = 0x0080_0000;
const HOP_COUNT: usize = 44;

#[cfg(target_os = "macos")]
const _: () = {
    assert!(
        offset_of!(libc::rt_msghdr, rtm_rmx) + offset_of!(libc::rt_metrics, rmx_hopcount)
            == HOP_COUNT
    );
    assert!(RTF_MULTICAST == libc::RTF_MULTICAST);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::misc) struct HostRoute<const N: usize> {
    pub prefix: [u8; N],
    pub prefix_len: u8,
    pub next_hop: [u8; N],
    pub if_index: u32,
    pub luid: u64,
    pub is_gateway: bool,
    pub is_loopback: bool,
    pub metric: u32,
}

impl<const N: usize> HostRoute<N> {
    fn new(iface: &HostInterface, prefix: [u8; N], prefix_len: u8, next_hop: [u8; N]) -> Self {
        Self {
            prefix,
            prefix_len,
            next_hop,
            if_index: iface.index,
            luid: iface.luid(),
            is_gateway: next_hop != [0; N],
            is_loopback: iface.is_loopback(),
            // A link subnet inferred from an address has no separate route cost.
            metric: 0,
        }
    }
}

// Each variable-length sockaddr is aligned to 4 bytes on Darwin, even on
// arm64. A compressed /0 mask occupies one word with sa_len == 0.
pub(super) fn take_addr<'a>(payload: &mut &'a [u8]) -> Result<&'a [u8], u32> {
    let &len = payload.first().ok_or(err::ERROR_INVALID_DATA)?;
    let step = darwin_sa_step(len);
    let (slot, rest) = payload
        .split_at_checked(step)
        .ok_or(err::ERROR_INVALID_DATA)?;
    *payload = rest;
    Ok(&slot[..usize::from(len)])
}

fn address<const N: usize>(sa: &[u8], offset: usize) -> Result<[u8; N], u32> {
    let mut ip: [u8; N] = sa
        .get(offset..offset + N)
        .ok_or(err::ERROR_INVALID_DATA)?
        .try_into()
        .unwrap();
    if N == 16 && ip[0] == 0xfe && ip[1] & 0xc0 == 0x80 {
        // KAME embeds the interface number in a link-local address.
        ip[2] = 0;
        ip[3] = 0;
    }
    Ok(ip)
}

fn network<const N: usize>(
    mut prefix: [u8; N],
    flags: i32,
    netmask: Option<&[u8]>,
    offset: usize,
) -> Option<([u8; N], u8)> {
    if flags & DARWIN_RTF_HOST != 0 {
        return Some((prefix, (N * 8) as u8));
    }
    let Some(mask) = netmask else {
        return (prefix == [0; N]).then_some((prefix, 0));
    };
    let is_default = prefix == [0; N];
    let mut width = 0;
    for (i, octet) in prefix.iter_mut().enumerate() {
        // Omitted trailing mask bytes are zero. Reject discontiguous masks,
        // which cannot be represented by a Windows IP_ADDRESS_PREFIX.
        let m = mask.get(offset + i).copied().unwrap_or(0);
        let ones = m.leading_ones();
        if m.count_ones() != ones || (m != 0 && width != i * 8) {
            return None;
        }
        width += ones as usize;
        *octet &= m;
    }
    (width != 0 || is_default).then_some((prefix, width as u8))
}

fn parse<const N: usize>(
    ifaces: &[HostInterface],
    mut dump: &[u8],
    family: u8,
    offset: usize,
) -> Result<Vec<HostRoute<N>>, u32> {
    let mut rows: Vec<HostRoute<N>> = Vec::new();
    let mut seen = HashMap::new();
    while !dump.is_empty() {
        if dump.len() < DARWIN_RT_MSGHDR_LEN || dump[2] != DARWIN_RTM_VERSION {
            return Err(err::ERROR_INVALID_DATA);
        }
        let len = u16::from_ne_bytes([dump[0], dump[1]]) as usize;
        if len < DARWIN_RT_MSGHDR_LEN || len > dump.len() {
            return Err(err::ERROR_INVALID_DATA);
        }
        let (record, rest) = dump.split_at(len);
        dump = rest;
        let index = u16::from_ne_bytes([record[4], record[5]]) as u32;
        let flags = i32::from_ne_bytes(record[8..12].try_into().unwrap());
        let addrs = i32::from_ne_bytes(record[12..16].try_into().unwrap());
        let hidden = DARWIN_RTF_REJECT | DARWIN_RTF_BLACKHOLE | DARWIN_RTF_WASCLONED;
        let required = DARWIN_RTA_DST | DARWIN_RTA_GATEWAY;
        if record[3] != RTM_GET
            || flags & DARWIN_RTF_UP == 0
            || flags & hidden != 0
            || flags & (DARWIN_RTF_GATEWAY | RTF_MULTICAST) == (DARWIN_RTF_GATEWAY | RTF_MULTICAST)
            || addrs & required != required
        {
            continue;
        }
        let Some(iface) = ifaces.iter().find(|i| i.index == index && index != 0) else {
            // The interface disappeared between the two read-only queries.
            continue;
        };
        let mut payload = &record[DARWIN_RT_MSGHDR_LEN..];
        let dst = take_addr(&mut payload)?;
        let gw = take_addr(&mut payload)?;
        let mask = if addrs & DARWIN_RTA_NETMASK != 0 {
            Some(take_addr(&mut payload)?)
        } else {
            None
        };
        if dst.len() < 2 || gw.len() < 2 {
            return Err(err::ERROR_INVALID_DATA);
        }
        if dst[1] != family {
            continue;
        }
        let Some((prefix, width)) = network(address(dst, offset)?, flags, mask, offset) else {
            continue;
        };
        // A scoped default must never be treated as a global route. Retain
        // scoped IPv6 link- and site-local prefixes so NetIO can resolve
        // explicit zones and reject ambiguous unscoped destinations.
        if flags & DARWIN_RTF_IFSCOPE != 0
            && !(N == 16 && width >= 10 && prefix[0] == 0xfe && prefix[1] & 0x80 != 0)
        {
            continue;
        }
        let next_hop = if flags & DARWIN_RTF_GATEWAY != 0 {
            if gw[1] != family {
                continue;
            }
            let ip = address(gw, offset)?;
            if ip == [0; N] {
                continue;
            }
            ip
        } else if gw[1] == family || gw[1] == DARWIN_AF_LINK {
            [0; N]
        } else {
            continue;
        };
        // Darwin reports rmx_hopcount as the per-route metric. It is
        // independent of the interface's automatic metric.
        let metric = u32::from_ne_bytes(record[HOP_COUNT..HOP_COUNT + 4].try_into().unwrap());
        let slot = *seen
            .entry((index, prefix, width, next_hop))
            .or_insert(rows.len());
        if slot == rows.len() {
            let mut row = HostRoute::new(iface, prefix, width, next_hop);
            row.metric = metric;
            rows.push(row);
        } else {
            rows[slot].metric = rows[slot].metric.min(metric);
        }
    }
    Ok(rows)
}

// Queries that require gateways or reliable change detection must preserve
// access failures. The NSI table view can still show directly connected
// prefixes when PF_ROUTE is unavailable, without fabricating a default route.
fn read_dump(af: i32, allow_on_link: bool) -> Result<Option<Vec<u8>>, u32> {
    match sysctl_rt_query(af, libc::NET_RT_DUMP, 0) {
        Ok(buf) => Ok(Some(buf)),
        Err(err::ERROR_ACCESS_DENIED | err::ERROR_NOT_SUPPORTED) if allow_on_link => Ok(None),
        Err(error) => Err(error),
    }
}

pub(in crate::misc) fn read_ipv4_routes(
    ifaces: &[HostInterface],
    allow_on_link: bool,
) -> Result<Vec<HostRoute<4>>, u32> {
    let mut routes = host_v4_routes(ifaces, read_dump(libc::AF_INET, allow_on_link)?.as_deref())?;
    crate::misc::iphlpapi::tables::apply_routes(&mut routes, ifaces);
    Ok(routes)
}

pub(super) fn read_ipv6_routes(
    ifaces: &[HostInterface],
    allow_on_link: bool,
) -> Result<Vec<HostRoute<16>>, u32> {
    host_v6_routes(ifaces, read_dump(libc::AF_INET6, allow_on_link)?.as_deref())
}

pub(in crate::misc) fn host_v4_routes(
    ifaces: &[HostInterface],
    dump: Option<&[u8]>,
) -> Result<Vec<HostRoute<4>>, u32> {
    if let Some(buf) = dump {
        return parse(ifaces, buf, DARWIN_AF_INET, 4);
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for iface in ifaces.iter().filter(|i| i.is_up()) {
        for ip in &iface.ipv4 {
            let Some(prefix) = ip.subnet() else { continue };
            let row = HostRoute::new(iface, prefix, ip.prefix_len, [0; 4]);
            if seen.insert(row) {
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

pub(super) fn host_v6_routes(
    ifaces: &[HostInterface],
    dump: Option<&[u8]>,
) -> Result<Vec<HostRoute<16>>, u32> {
    if let Some(buf) = dump {
        return parse(ifaces, buf, DARWIN_AF_INET6, 8);
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for iface in ifaces.iter().filter(|i| i.is_up()) {
        for ip in &iface.ipv6 {
            let Some(prefix) = ip.subnet() else { continue };
            let row = HostRoute::new(iface, prefix, ip.prefix_len, [0; 16]);
            if seen.insert(row) {
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> HostInterface {
        HostInterface {
            index: 7,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            flags: (libc::IFF_UP | libc::IFF_RUNNING) as u32,
            ipv4: vec![interfaces::HostIpv4 {
                addr: [192, 0, 2, 4],
                mask: [255, 255, 255, 0],
                prefix_len: 24,
            }],
            ..Default::default()
        }
    }

    fn message(flags: i32, dst: &[u8], gateway: &[u8], mask: Option<&[u8]>) -> Vec<u8> {
        let mut data = vec![0u8; DARWIN_RT_MSGHDR_LEN];
        data[2] = DARWIN_RTM_VERSION;
        data[3] = RTM_GET;
        data[4..6].copy_from_slice(&7u16.to_ne_bytes());
        data[8..12].copy_from_slice(&(DARWIN_RTF_UP | flags).to_ne_bytes());
        let addrs = DARWIN_RTA_DST
            | DARWIN_RTA_GATEWAY
            | if mask.is_some() {
                DARWIN_RTA_NETMASK
            } else {
                0
            };
        data[12..16].copy_from_slice(&addrs.to_ne_bytes());
        for sa in [Some(dst), Some(gateway), mask].into_iter().flatten() {
            let start = data.len();
            data.extend_from_slice(sa);
            data.resize(start + darwin_sa_step(sa[0]), 0);
        }
        let size = data.len() as u16;
        data[..2].copy_from_slice(&size.to_ne_bytes());
        data
    }

    #[test]
    fn ipv6_routes_strip_embedded_zones_mask_nonbyte_prefixes_and_deduplicate() {
        let mut dst = [0u8; 28];
        dst[..2].copy_from_slice(&[28, DARWIN_AF_INET6]);
        dst[8..24].copy_from_slice(
            &"2001:db8:1:2:ffee::4"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .octets(),
        );
        let mut gw = dst;
        gw[8..24].copy_from_slice(&"fe80:7::5".parse::<std::net::Ipv6Addr>().unwrap().octets());
        let mut mask = [0u8; 17];
        mask[0] = 17;
        mask[8..16].fill(0xff);
        mask[16] = 0x80;
        let mut dump = message(DARWIN_RTF_GATEWAY, &dst, &gw, Some(&mask));
        let first_len = dump.len();
        dump[HOP_COUNT..HOP_COUNT + 4].copy_from_slice(&15u32.to_ne_bytes());
        dump.extend_from_within(..);
        let cost = first_len + HOP_COUNT;
        dump[cost..cost + 4].copy_from_slice(&4u32.to_ne_bytes());
        let mut direct = gw;
        direct[23] = 12;
        dump.extend(message(
            DARWIN_RTF_HOST | DARWIN_RTF_IFSCOPE,
            &direct,
            &[8, DARWIN_AF_LINK, 7, 0, 0, 0, 0, 0],
            None,
        ));
        let interfaces = [fixture()];
        let rows = host_v6_routes(&interfaces, Some(&dump)).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].luid, interfaces[0].luid());
        assert_eq!(rows[0].metric, 4);
        assert_eq!(rows[0].prefix_len, 65);
        assert_eq!(
            std::net::Ipv6Addr::from(rows[0].prefix).to_string(),
            "2001:db8:1:2:8000::"
        );
        assert_eq!(
            std::net::Ipv6Addr::from(rows[0].next_hop).to_string(),
            "fe80::5"
        );
        assert!(rows[0].is_gateway);
        assert_eq!(rows[1].prefix_len, 128);
        assert_eq!(
            std::net::Ipv6Addr::from(rows[1].prefix).to_string(),
            "fe80::c"
        );
        assert!(!rows[1].is_gateway);
    }

    #[test]
    fn malformed_dumps_never_publish_partial_or_inferred_rows() {
        let interfaces = [fixture()];
        let dst = [8, DARWIN_AF_INET, 0, 0, 192, 0, 2, 12];
        let gw = [8, DARWIN_AF_INET, 0, 0, 192, 0, 2, 1];
        let good = message(
            DARWIN_RTF_GATEWAY,
            &dst,
            &gw,
            Some(&[7, 0, 0, 0, 255, 255, 255]),
        );
        assert_eq!(host_v4_routes(&interfaces, Some(&good)).unwrap().len(), 1);
        for size in 1..good.len() {
            let mut partial = good.clone();
            partial.extend_from_slice(&good[..size]);
            assert_eq!(
                host_v4_routes(&interfaces, Some(&partial)),
                Err(err::ERROR_INVALID_DATA)
            );
        }
        let mut bad = good;
        bad[DARWIN_RT_MSGHDR_LEN] = 255;
        assert_eq!(
            host_v4_routes(&interfaces, Some(&bad)),
            Err(err::ERROR_INVALID_DATA)
        );
        bad[2] = DARWIN_RTM_VERSION - 1;
        assert_eq!(
            host_v4_routes(&interfaces, Some(&bad)),
            Err(err::ERROR_INVALID_DATA)
        );
        let holes = message(
            DARWIN_RTF_GATEWAY,
            &dst,
            &gw,
            Some(&[7, 0, 0, 0, 255, 0, 255]),
        );
        let zero = [8, DARWIN_AF_INET, 0, 0, 0, 0, 0, 0];
        let empty_gateway = message(DARWIN_RTF_GATEWAY, &zero, &zero, Some(&[0]));
        let invalid_default = message(DARWIN_RTF_GATEWAY, &dst, &gw, Some(&[0]));
        let multicast = message(DARWIN_RTF_GATEWAY | RTF_MULTICAST, &zero, &gw, Some(&[0]));
        let mut wrong_type = message(DARWIN_RTF_GATEWAY, &zero, &gw, Some(&[0]));
        wrong_type[3] = 1; // RTM_ADD
        let excluded = message(DARWIN_RTF_BLACKHOLE, &dst, &gw, None);
        for dump in [
            holes,
            empty_gateway,
            invalid_default,
            multicast,
            wrong_type,
            excluded,
            Vec::new(),
        ] {
            assert!(host_v4_routes(&interfaces, Some(&dump)).unwrap().is_empty());
        }
        assert_eq!(host_v4_routes(&interfaces, None).unwrap().len(), 1);
    }
}
