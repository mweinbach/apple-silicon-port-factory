//! Stable NSI keys for one-shot watches and NetIO change callbacks.
//! The caller only needs identifiers to query the new state. Keep a keyed
//! digest of mutable properties and omit volatile traffic counters.

use super::*;
use std::collections::BTreeMap;
use std::net::IpAddr;

const AF_UNSPEC: u16 = 0;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;

#[derive(Clone, Copy)]
pub(in crate::misc) enum ChangeTable {
    Interfaces,
    Unicast,
    Routes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::misc) enum ChangeTarget {
    Interface(u16),
    Address(IpAddr, u32),
    Route(IpAddr, u8, IpAddr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::misc) struct ChangeKey {
    pub luid: u64,
    pub index: u32,
    pub target: ChangeTarget,
}

pub(in crate::misc) type ChangeSnapshot = BTreeMap<ChangeKey, u64>;

// Preserve errors for callers that need the actual route dump, particularly
// gateway queries and watches. The older NSI tables permit an on-link fallback.
#[derive(Clone, Copy, Hash)]
pub(in crate::misc) struct LocalRoute {
    pub luid: u64,
    pub index: u32,
    pub prefix: IpAddr,
    pub width: u8,
    pub next_hop: IpAddr,
    pub metric: u32,
}

pub(in crate::misc) fn local_routes(
    interfaces: &[HostInterface],
    family: u16,
) -> Result<Vec<LocalRoute>, DWORD> {
    if !matches!(family, AF_UNSPEC | AF_INET | AF_INET6) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut routes = Vec::new();
    if family != AF_INET6 {
        routes.extend(
            routes::read_ipv4_routes(interfaces, false)?
                .into_iter()
                .map(|r| LocalRoute {
                    luid: r.luid,
                    index: r.if_index,
                    prefix: r.prefix.into(),
                    width: r.prefix_len,
                    next_hop: r.next_hop.into(),
                    metric: r.metric,
                }),
        );
    }
    if family != AF_INET {
        routes.extend(
            routes::read_ipv6_routes(interfaces, false)?
                .into_iter()
                .map(|r| LocalRoute {
                    luid: r.luid,
                    index: r.if_index,
                    prefix: r.prefix.into(),
                    width: r.prefix_len,
                    next_hop: r.next_hop.into(),
                    metric: r.metric,
                }),
        );
    }
    Ok(routes)
}

pub(in crate::misc) fn change_snapshot(
    table: ChangeTable,
    family: u16,
) -> Result<ChangeSnapshot, DWORD> {
    if !matches!(family, AF_UNSPEC | AF_INET | AF_INET6) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut rows = BTreeMap::new();
    let mut add = |luid, index, target, value| {
        rows.insert(
            ChangeKey {
                luid,
                index,
                target,
            },
            value,
        );
    };
    match table {
        ChangeTable::Interfaces => {
            for iface in &try_enumerate_host_interfaces()? {
                let stamp = monitor::fingerprint(&(
                    &iface.name,
                    iface.flags,
                    iface.mtu,
                    iface.mac,
                    iface.mac_len,
                    iface.speed,
                ));
                for af in [AF_INET, AF_INET6] {
                    if family == AF_UNSPEC || family == af {
                        add(
                            iface.luid(),
                            iface.index,
                            ChangeTarget::Interface(af),
                            stamp,
                        );
                    }
                }
            }
        }
        ChangeTable::Unicast => {
            for iface in &try_enumerate_host_interfaces()? {
                if family != AF_INET6 {
                    for ip in &iface.ipv4 {
                        add(
                            iface.luid(),
                            iface.index,
                            ChangeTarget::Address(ip.addr.into(), 0),
                            monitor::fingerprint(&ip.mask),
                        );
                    }
                }
                if family != AF_INET {
                    for ip in &iface.ipv6 {
                        add(
                            iface.luid(),
                            iface.index,
                            ChangeTarget::Address(ip.addr.into(), ip.scope_id),
                            monitor::fingerprint(&(ip.prefix_len, ip.contiguous_mask)),
                        );
                    }
                }
            }
        }
        ChangeTable::Routes => {
            // Watch only real routing snapshots. A failed query cannot be
            // interpreted as deletion of previously known routes.
            for r in local_routes(&try_enumerate_host_interfaces()?, family)? {
                add(
                    r.luid,
                    r.index,
                    ChangeTarget::Route(r.prefix, r.width, r.next_hop),
                    monitor::fingerprint(&r),
                );
            }
        }
    }
    Ok(rows)
}
