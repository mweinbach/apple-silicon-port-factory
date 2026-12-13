//! Read-only IPv4 and IPv6 neighbour snapshots. No address resolution or
//! network I/O is initiated. Darwin cache data stays in the caller's process.
//! Based on Wine 12.0-rc2 dlls/nsiproxy.sys/ip.c and include/wine/nsi.h.
//! Copyright (C) 2003, 2006, 2011 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::types::err;
use std::collections::BTreeSet;

const RTF_LLINFO: i32 = 0x400;
const RTF_ROUTER: i32 = 0x1000_0000;
const SIN_ROUTER: u16 = 2;
const NLNS_UNREACHABLE: u32 = 0;
const NLNS_REACHABLE: u32 = 5;
const NLNS_PERMANENT: u32 = 6;
const MULTICAST: [[u8; 4]; 2] = [[224, 0, 0, 22], [239, 255, 255, 250]];

const _: () = {
    assert!(size_of::<NsiIpv4NeighbourKey>() == 24);
    assert!(size_of::<NsiIpv6NeighbourKey>() == 32);
    assert!(size_of::<NsiIpNeighbourRw>() == 32);
    assert!(size_of::<NsiIpNeighbourDynamic>() == 16);
};

#[cfg(target_os = "macos")]
const _: () = {
    assert!(size_of::<libc::rt_msghdr>() == DARWIN_RT_MSGHDR_LEN);
    assert!(offset_of!(libc::rt_msghdr, rtm_rmx) + offset_of!(libc::rt_metrics, rmx_expire) == 48);
    assert!(offset_of!(libc::sockaddr_inarp, sin_other) == 14);
    assert!(offset_of!(libc::sockaddr_dl, sdl_data) == 8);
    assert!(RTF_LLINFO == libc::RTF_LLINFO && RTF_ROUTER == libc::RTF_ROUTER);
};

fn row(luid: u64, ip: &[u8], mac: &[u8], state: u32, router: bool) -> TableRow {
    let key = if ip.len() == 4 {
        struct_to_bytes(&NsiIpv4NeighbourKey {
            luid,
            luid2: luid,
            addr: ip.try_into().unwrap(),
            pad: 0,
        })
    } else {
        struct_to_bytes(&NsiIpv6NeighbourKey {
            luid,
            luid2: luid,
            addr: ip.try_into().unwrap(),
        })
    };
    let mut rw = NsiIpNeighbourRw::default();
    rw.phys_addr[..mac.len()].copy_from_slice(mac);
    let dynamic = NsiIpNeighbourDynamic {
        state,
        is_router: router as u8,
        is_unreachable: (state == NLNS_UNREACHABLE) as u8,
        phys_addr_len: mac.len() as u16,
        // The Darwin cache reports an expiry, not elapsed reachability time.
        ..Default::default()
    };
    TableRow {
        key,
        rw: struct_to_bytes(&rw),
        dynamic: struct_to_bytes(&dynamic),
        static_data: Vec::new(),
    }
}

fn parse(mut dump: &[u8], family: u8, interfaces: &[(u32, u64)]) -> Result<Vec<TableRow>, u32> {
    let mut rows = Vec::new();
    let mut groups = BTreeSet::new();
    while !dump.is_empty() {
        if dump.len() < DARWIN_RT_MSGHDR_LEN {
            return Err(err::ERROR_INVALID_DATA);
        }
        let len = u16::from_ne_bytes([dump[0], dump[1]]) as usize;
        if len < DARWIN_RT_MSGHDR_LEN || len > dump.len() || dump[2] != DARWIN_RTM_VERSION {
            return Err(err::ERROR_INVALID_DATA);
        }
        let (record, rest) = dump.split_at(len);
        dump = rest;
        let flags = i32::from_ne_bytes(record[8..12].try_into().unwrap());
        let addrs = i32::from_ne_bytes(record[12..16].try_into().unwrap());
        let needed = DARWIN_RTA_DST | DARWIN_RTA_GATEWAY;
        if flags & RTF_LLINFO == 0 || addrs & needed != needed {
            continue;
        }

        // DST and GATEWAY are the first two sockaddr slots, rounded to
        // DWORD boundaries. Variable length sockaddr_dl includes a name.
        let payload = &record[DARWIN_RT_MSGHDR_LEN..];
        let dst_len = *payload.first().ok_or(err::ERROR_INVALID_DATA)?;
        let dst = payload
            .get(..dst_len as usize)
            .ok_or(err::ERROR_INVALID_DATA)?;
        let link = payload
            .get(darwin_sa_step(dst_len)..)
            .ok_or(err::ERROR_INVALID_DATA)?;
        let link_len = *link.first().ok_or(err::ERROR_INVALID_DATA)? as usize;
        let link = link.get(..link_len).ok_or(err::ERROR_INVALID_DATA)?;
        if dst.len() < 2 || link.len() < 2 {
            return Err(err::ERROR_INVALID_DATA);
        }
        if dst[1] != family || link[1] != DARWIN_AF_LINK {
            continue;
        }
        if link.len() < 8 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let index = u16::from_ne_bytes([link[2], link[3]]) as u32;
        let Some(&(_, luid)) = interfaces.iter().find(|(idx, _)| *idx == index) else {
            // An interface may have vanished between the two snapshots.
            continue;
        };
        let start = 8 + link[5] as usize;
        let mac_len = link[6] as usize;
        let mac = link
            .get(start..start + mac_len)
            .ok_or(err::ERROR_INVALID_DATA)?;
        if mac.is_empty() || mac_len > IF_MAX_PHYS_ADDRESS_LENGTH {
            continue;
        }
        let expire = i32::from_ne_bytes(record[48..52].try_into().unwrap());
        let mut state = if flags & DARWIN_RTF_REJECT != 0 {
            NLNS_UNREACHABLE
        } else if expire == 0 {
            NLNS_PERMANENT
        } else {
            NLNS_REACHABLE
        };
        let mut router = flags & RTF_ROUTER != 0;
        if family == DARWIN_AF_INET {
            let ip: [u8; 4] = dst
                .get(4..8)
                .ok_or(err::ERROR_INVALID_DATA)?
                .try_into()
                .unwrap();
            if dst.len() >= 16 {
                router |= u16::from_ne_bytes([dst[14], dst[15]]) & SIN_ROUTER != 0;
            }
            if MULTICAST.contains(&ip) {
                groups.insert((luid, ip));
                state = NLNS_PERMANENT;
                router = false;
            }
            rows.push(row(luid, &ip, mac, state, router));
        } else {
            let mut ip: [u8; 16] = dst
                .get(8..24)
                .ok_or(err::ERROR_INVALID_DATA)?
                .try_into()
                .unwrap();
            if ip[0] == 0xfe && ip[1] & 0xc0 == 0x80 {
                // KAME embeds the interface index in the second word.
                ip[2..4].fill(0);
            }
            rows.push(row(luid, &ip, mac, state, router));
        }
    }
    if family == DARWIN_AF_INET {
        // Windows includes these two permanent multicast records per
        // interface. As in Wine, never invent a missing physical address.
        for &(_, luid) in interfaces {
            for group in MULTICAST {
                if !groups.contains(&(luid, group)) {
                    rows.push(row(luid, &group, &[], NLNS_PERMANENT, false));
                }
            }
        }
    }
    Ok(rows)
}

pub(super) fn snapshot(family: u8) -> Result<Vec<TableRow>, u32> {
    let dump = sysctl_rt_query(family.into(), libc::NET_RT_FLAGS, RTF_LLINFO)?;
    let interfaces: Vec<_> = try_enumerate_host_interfaces()?
        .into_iter()
        .map(|iface| (iface.index, iface.luid()))
        .collect();
    if interfaces.is_empty() {
        return Err(ERROR_NOT_FOUND);
    }
    let mut rows = parse(&dump, family, &interfaces)?;
    if family == DARWIN_AF_INET {
        for item in crate::misc::iphlpapi::tables::neighbours() {
            if interfaces.iter().any(|&(_, luid)| luid == item.luid) {
                let state = if item.permanent { NLNS_PERMANENT } else { NLNS_REACHABLE };
                let entry = row(item.luid, &item.ip, &item.physical, state, false);
                rows.retain(|r| r.key != entry.key);
                rows.push(entry);
            }
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(family: u8) -> Vec<u8> {
        let dst_len = if family == DARWIN_AF_INET { 16 } else { 28 };
        let mut data = vec![0u8; DARWIN_RT_MSGHDR_LEN + dst_len + 20];
        let len = data.len() as u16;
        data[..2].copy_from_slice(&len.to_ne_bytes());
        data[2] = DARWIN_RTM_VERSION;
        data[8..12].copy_from_slice(&RTF_LLINFO.to_ne_bytes());
        data[12..16].copy_from_slice(&3u32.to_ne_bytes());
        data[48..52].copy_from_slice(&42u32.to_ne_bytes());
        let (dst, link) = data[DARWIN_RT_MSGHDR_LEN..].split_at_mut(dst_len);
        dst[0] = dst_len as u8;
        dst[1] = family;
        if family == DARWIN_AF_INET {
            dst[4..8].copy_from_slice(&[192, 0, 2, 7]);
            dst[14..16].copy_from_slice(&SIN_ROUTER.to_ne_bytes());
        } else {
            dst[8..12].copy_from_slice(&[0xfe, 0x80, 0, 7]);
            dst[23] = 1;
        }
        link[..8].copy_from_slice(&[17, DARWIN_AF_LINK, 7, 0, 6, 3, 6, 0]);
        link[8..11].copy_from_slice(b"en0");
        link[11..17].copy_from_slice(&[2, 3, 4, 5, 6, 7]);
        data
    }

    #[test]
    fn arp_flags_interface_and_multicast_rows_are_stable() {
        let luid = make_luid(6, 7);
        let mut dump = record(DARWIN_AF_INET);
        let mut group = dump.clone();
        group[DARWIN_RT_MSGHDR_LEN + 4..DARWIN_RT_MSGHDR_LEN + 8].copy_from_slice(&MULTICAST[0]);
        dump.extend(group);
        let rows = parse(&dump, DARWIN_AF_INET, &[(7, luid)]).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(&rows[0].key[..8], &luid.to_ne_bytes());
        assert_eq!(&rows[0].key[8..16], &luid.to_ne_bytes());
        assert_eq!(&rows[0].key[16..20], &[192, 0, 2, 7]);
        assert_eq!(&rows[0].rw[..6], &[2, 3, 4, 5, 6, 7]);
        assert_eq!(&rows[0].dynamic[..4], &NLNS_REACHABLE.to_ne_bytes());
        assert_eq!(&rows[0].dynamic[8..12], &[1, 0, 6, 0]);
        assert_eq!(&rows[1].key[16..20], &MULTICAST[0]);
        assert_eq!(&rows[2].key[16..20], &MULTICAST[1]);
        for row in &rows[1..] {
            assert_eq!(&row.dynamic[..4], &NLNS_PERMANENT.to_ne_bytes());
            assert_eq!(&row.dynamic[8..10], &[0, 0]);
        }
        assert_eq!(&rows[2].dynamic[10..12], &[0, 0]);
    }

    #[test]
    fn neighbour_parser_rejects_truncated_records_and_clears_ipv6_scope_word() {
        let interfaces = [(7, make_luid(6, 7))];
        let mut data = record(DARWIN_AF_INET6);
        let rows = parse(&data, DARWIN_AF_INET6, &interfaces).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(&rows[0].key[16..20], &[0xfe, 0x80, 0, 0]);
        assert_eq!(rows[0].key[31], 1);
        for length in 1..data.len() {
            assert!(matches!(
                parse(&data[..length], DARWIN_AF_INET6, &interfaces),
                Err(err::ERROR_INVALID_DATA)
            ));
        }
        data[DARWIN_RT_MSGHDR_LEN + 28 + 5] = 250;
        assert!(matches!(
            parse(&data, DARWIN_AF_INET6, &interfaces),
            Err(err::ERROR_INVALID_DATA)
        ));
        data[..2].fill(0);
        assert!(matches!(
            parse(&data, DARWIN_AF_INET6, &interfaces),
            Err(err::ERROR_INVALID_DATA)
        ));
    }
}
