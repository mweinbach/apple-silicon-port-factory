//! Shared read-only interface snapshot for IP Helper and NSI.
//! Darwin counter mapping adapted from Wine 12.0-rc2 dlls/nsiproxy.sys/ndis.c.
//! Copyright (C) 2003, 2006, 2011 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::types::{errno_to_win32, last_errno};
use std::ffi::CStr;

#[derive(Clone, Debug)]
pub(in crate::misc) struct HostIpv4 {
    pub addr: [u8; 4],
    pub mask: [u8; 4],
    pub prefix_len: u8,
}

#[derive(Clone, Debug)]
pub(in crate::misc) struct HostIpv6 {
    pub addr: [u8; 16],
    pub scope_id: u32,
    pub prefix_len: u8,
    pub contiguous_mask: bool,
}

#[derive(Clone, Debug, Default)]
pub(in crate::misc) struct HostInterface {
    pub name: String,
    pub index: u32,
    pub flags: u32,
    pub mac: [u8; IF_MAX_PHYS_ADDRESS_LENGTH],
    pub mac_len: usize,
    pub if_type: u32,
    pub mtu: u32,
    pub speed: u64,
    pub counters: [u64; 18], // MIB_IF_ROW2 statistics in field order
    pub ipv4: Vec<HostIpv4>,
    pub ipv6: Vec<HostIpv6>,
}

impl HostIpv4 {
    pub fn subnet(&self) -> Option<[u8; 4]> {
        let mask = u32::from_be_bytes(self.mask);
        if mask == 0
            || mask.leading_ones() != u32::from(self.prefix_len)
            || mask.count_ones() != mask.leading_ones()
        {
            return None;
        }
        Some((u32::from_be_bytes(self.addr) & mask).to_be_bytes())
    }
}

impl HostIpv6 {
    pub fn subnet(&self) -> Option<[u8; 16]> {
        if !self.contiguous_mask || !(1..=128).contains(&self.prefix_len) {
            return None;
        }
        let mask = u128::MAX << (128 - self.prefix_len);
        Some((u128::from_be_bytes(self.addr) & mask).to_be_bytes())
    }
}

impl HostInterface {
    pub fn luid(&self) -> u64 {
        super::make_luid(self.if_type, self.index)
    }

    pub fn guid(&self) -> GUID {
        super::if_guid(&self.name, self.index)
    }

    pub fn device_name(&self) -> String {
        format!(r"\DEVICE\TCPIP_{:?}", self.guid())
    }

    pub fn is_up(&self) -> bool {
        (self.flags & (libc::IFF_UP as u32)) != 0
    }

    pub fn connected(&self) -> bool {
        self.is_up() && self.flags & libc::IFF_RUNNING as u32 != 0
    }

    // NDIS_MEDIUM, NDIS_PHYSICAL_MEDIUM and NET_IF_ACCESS_TYPE.
    pub fn media(&self) -> (u32, u32, u32) {
        match self.if_type {
            IF_TYPE_SOFTWARE_LOOPBACK => (17, 0, NET_IF_ACCESS_LOOPBACK),
            IF_TYPE_PPP => (3, 0, NET_IF_ACCESS_POINT_TO_POINT),
            IF_TYPE_IEEE80211 => (16, 9, NET_IF_ACCESS_BROADCAST),
            _ => (0, 0, NET_IF_ACCESS_BROADCAST),
        }
    }

    // Windows interface-cost convention shared by NSI, NetIO and GAA.
    pub fn metric(&self) -> u32 {
        if self.is_loopback() {
            75
        } else {
            25
        }
    }

    pub fn is_loopback(&self) -> bool {
        (self.flags & (libc::IFF_LOOPBACK as u32)) != 0 || self.if_type == IF_TYPE_SOFTWARE_LOOPBACK
    }
}

fn classify_if_type(flags: u32, sdl_type: u8, mac_len: usize) -> u32 {
    if (flags & (libc::IFF_LOOPBACK as u32)) != 0 || sdl_type == 24 {
        IF_TYPE_SOFTWARE_LOOPBACK
    } else if (flags & (libc::IFF_POINTOPOINT as u32)) != 0 || sdl_type == 23 {
        IF_TYPE_PPP
    } else if sdl_type == 71 {
        IF_TYPE_IEEE80211
    } else if sdl_type == 6 || mac_len == 6 {
        IF_TYPE_ETHERNET_CSMACD
    } else {
        IF_TYPE_OTHER
    }
}

pub(in crate::misc) fn try_enumerate_host_interfaces() -> Result<Vec<HostInterface>, u32> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 {
        return Err(errno_to_win32(last_errno()));
    }
    if head.is_null() {
        return Ok(Vec::new());
    }

    let mut ifaces: Vec<HostInterface> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                let flags = ifa.ifa_flags;
                let idx_pos = if let Some(pos) = ifaces.iter().position(|x| x.name == name) {
                    ifaces[pos].flags |= flags;
                    pos
                } else {
                    let os_idx = libc::if_nametoindex(ifa.ifa_name);
                    let if_type = classify_if_type(flags, 0, 0);
                    ifaces.push(HostInterface {
                        name,
                        index: os_idx,
                        flags,
                        if_type,
                        ..Default::default()
                    });
                    ifaces.len() - 1
                };

                if !ifa.ifa_addr.is_null() {
                    let sa = ifa.ifa_addr as *const u8;
                    let sa_len = (*ifa.ifa_addr).sa_len as usize;
                    let family = (*ifa.ifa_addr).sa_family as i32;

                    if family == libc::AF_LINK && sa_len >= 8 {
                        // Darwin sockaddr_dl: sdl_len@0, sdl_family@1, sdl_index@2 (u16),
                        // sdl_type@4, sdl_nlen@5, sdl_alen@6, sdl_slen@7, sdl_data@8.
                        let sdl_index = (sa.add(2) as *const u16).read_unaligned() as u32;
                        let sdl_type = sa.add(4).read_unaligned();
                        let sdl_nlen = sa.add(5).read_unaligned() as usize;
                        let sdl_alen = sa.add(6).read_unaligned() as usize;
                        let iface = &mut ifaces[idx_pos];
                        if sdl_index != 0 {
                            iface.index = sdl_index;
                        }
                        if sdl_alen > 0 && 8 + sdl_nlen + sdl_alen <= sa_len {
                            let copy_len = sdl_alen.min(IF_MAX_PHYS_ADDRESS_LENGTH);
                            std::ptr::copy_nonoverlapping(
                                sa.add(8 + sdl_nlen),
                                iface.mac.as_mut_ptr(),
                                copy_len,
                            );
                            iface.mac_len = copy_len;
                        }
                        iface.if_type = classify_if_type(iface.flags, sdl_type, iface.mac_len);
                        if !ifa.ifa_data.is_null() {
                            let data = ifa.ifa_data.cast::<libc::if_data>().read_unaligned();
                            iface.mtu = data.ifi_mtu;
                            iface.speed = data.ifi_baudrate as u64;
                            // InOctets through OutQLen in MIB_IF_ROW2 order.
                            // Darwin supplies packet counts but no octet breakdown.
                            iface.counters = [
                                data.ifi_ibytes,
                                data.ifi_ipackets.saturating_sub(data.ifi_imcasts),
                                data.ifi_imcasts,
                                data.ifi_iqdrops,
                                data.ifi_ierrors,
                                data.ifi_noproto,
                                0,
                                0,
                                0,
                                data.ifi_obytes,
                                data.ifi_opackets.saturating_sub(data.ifi_omcasts),
                                data.ifi_omcasts,
                                0,
                                data.ifi_oerrors,
                                0,
                                0,
                                0,
                                0,
                            ]
                            .map(u64::from);
                        }
                    } else if family == libc::AF_INET && sa_len >= 8 {
                        let mut addr = [0u8; 4];
                        std::ptr::copy_nonoverlapping(sa.add(4), addr.as_mut_ptr(), 4);
                        let mut mask = [0u8; 4];
                        if !ifa.ifa_netmask.is_null() {
                            let mlen = (*ifa.ifa_netmask).sa_len as usize;
                            let avail = mlen.saturating_sub(4).min(4);
                            if avail > 0 {
                                std::ptr::copy_nonoverlapping(
                                    (ifa.ifa_netmask as *const u8).add(4),
                                    mask.as_mut_ptr(),
                                    avail,
                                );
                            }
                        }
                        let prefix_len = u32::from_be_bytes(mask).leading_ones() as u8;
                        ifaces[idx_pos].ipv4.push(HostIpv4 {
                            addr,
                            mask,
                            prefix_len,
                        });
                    } else if family == libc::AF_INET6 && sa_len >= 24 {
                        let mut addr = [0u8; 16];
                        std::ptr::copy_nonoverlapping(sa.add(8), addr.as_mut_ptr(), 16);
                        let mut scope_id = if sa_len >= 28 {
                            (sa.add(24) as *const u32).read_unaligned()
                        } else {
                            0
                        };
                        // Strip KAME embedded interface index in link-local IPv6 (fe80::/10).
                        if addr[0] == 0xFE && (addr[1] & 0xC0) == 0x80 {
                            let embedded = u16::from_be_bytes([addr[2], addr[3]]) as u32;
                            if scope_id == 0 && embedded != 0 {
                                scope_id = embedded;
                            }
                            addr[2] = 0;
                            addr[3] = 0;
                        }
                        let mut mask = [0u8; 16];
                        if !ifa.ifa_netmask.is_null() {
                            let mlen = (*ifa.ifa_netmask).sa_len as usize;
                            let avail = mlen.saturating_sub(8).min(16);
                            if avail > 0 {
                                std::ptr::copy_nonoverlapping(
                                    (ifa.ifa_netmask as *const u8).add(8),
                                    mask.as_mut_ptr(),
                                    avail,
                                );
                            }
                        }
                        let prefix_len: u8 = mask.iter().map(|b| b.count_ones() as u8).sum();
                        let contiguous_mask =
                            u128::from_be_bytes(mask).leading_ones() == prefix_len as u32;
                        ifaces[idx_pos].ipv6.push(HostIpv6 {
                            addr,
                            scope_id,
                            prefix_len,
                            contiguous_mask,
                        });
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }

    unsafe {
        libc::freeifaddrs(head);
    }

    // An interface may have disappeared between getifaddrs and
    // if_nametoindex. Never substitute a potentially colliding local ordinal.
    ifaces.retain(|iface| iface.index != 0);
    crate::misc::iphlpapi::admin::apply_interfaces(&mut ifaces);
    Ok(ifaces)
}

// getifaddrs supplies if_data, whose byte counters and link speed are just
// 32 bits. Only detailed interface queries need the larger if_data64 records.
// Address/route lookups and notification polling stay on the cheaper snapshot.
pub(in crate::misc) fn try_enumerate_interface_stats() -> Result<Vec<HostInterface>, u32> {
    let ifaces = try_enumerate_host_interfaces()?;
    #[cfg(target_os = "macos")]
    if !ifaces.is_empty() {
        let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
        // A message stream includes address records as well as one message
        // for each 16-bit interface index. Bound this supplementary buffer.
        return with_interface_stats(ifaces, sysctl_query_limited(&mut mib, 64 * 1024 * 1024));
    }
    Ok(ifaces)
}

#[cfg(target_os = "macos")]
const _: () = {
    assert!(size_of::<libc::if_msghdr2>() == 160);
    assert!(offset_of!(libc::if_msghdr2, ifm_index) == 12);
    assert!(offset_of!(libc::if_msghdr2, ifm_data) == 32);
    assert!(size_of::<libc::if_data64>() == 128);
    assert!(offset_of!(libc::if_data64, ifi_baudrate) == 16);
    assert!(offset_of!(libc::if_data64, ifi_ibytes) == 64);
    assert!(offset_of!(libc::if_data64, ifi_noproto) == 104);
};

#[cfg(target_os = "macos")]
fn with_interface_stats(
    mut ifaces: Vec<HostInterface>,
    source: Result<Vec<u8>, u32>,
) -> Result<Vec<HostInterface>, u32> {
    use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_INVALID_DATA};

    // Primary interface errors have already propagated. A sandbox may permit
    // getifaddrs but deny the supplementary dump. Its real 32-bit counters
    // remain usable in that case. Malformed records are never accepted.
    let bytes = match source {
        Ok(bytes) => bytes,
        Err(ERROR_ACCESS_DENIED) => return Ok(ifaces),
        Err(error) => return Err(error),
    };
    let mut dump = bytes.as_slice();
    while !dump.is_empty() {
        if dump.len() < 4 || dump[2] != DARWIN_RTM_VERSION {
            return Err(ERROR_INVALID_DATA);
        }
        let len = u16::from_ne_bytes([dump[0], dump[1]]) as usize;
        if len < 4 || len > dump.len() {
            return Err(ERROR_INVALID_DATA);
        }
        let (record, rest) = dump.split_at(len);
        dump = rest;
        if i32::from(record[3]) != libc::RTM_IFINFO2 {
            continue;
        }
        let mut payload = record
            .get(size_of::<libc::if_msghdr2>()..)
            .ok_or(ERROR_INVALID_DATA)?;
        // SAFETY: checked the full header length above. Darwin routing
        // messages have four-byte alignment and the fields are integers.
        let hdr = unsafe { record.as_ptr().cast::<libc::if_msghdr2>().read_unaligned() };
        const RTA_IFP: i32 = 0x10;
        if hdr.ifm_addrs & RTA_IFP == 0 {
            continue;
        }
        for _ in 0..(hdr.ifm_addrs & (RTA_IFP - 1)).count_ones() {
            routes::take_addr(&mut payload)?;
        }
        let link = routes::take_addr(&mut payload)?;
        if link.len() < 8 || link[1] != DARWIN_AF_LINK {
            return Err(ERROR_INVALID_DATA);
        }
        let name = link
            .get(8..8 + usize::from(link[5]))
            .ok_or(ERROR_INVALID_DATA)?;
        let index = u16::from_ne_bytes([link[2], link[3]]);
        // Never associate a reused index with a different adapter when the
        // interface set changes between getifaddrs and the routing dump.
        if index != hdr.ifm_index {
            continue;
        }
        let Some(iface) = ifaces
            .iter_mut()
            .find(|i| i.index == u32::from(index) && i.name.as_bytes() == name)
        else {
            continue;
        };
        let data = hdr.ifm_data;
        iface.speed = data.ifi_baudrate;
        iface.counters = [
            data.ifi_ibytes,
            data.ifi_ipackets.saturating_sub(data.ifi_imcasts),
            data.ifi_imcasts,
            data.ifi_iqdrops,
            data.ifi_ierrors,
            data.ifi_noproto,
            0,
            0,
            0,
            data.ifi_obytes,
            data.ifi_opackets.saturating_sub(data.ifi_omcasts),
            data.ifi_omcasts,
            hdr.ifm_snd_drops.max(0) as u64,
            data.ifi_oerrors,
            0,
            0,
            0,
            hdr.ifm_snd_len.max(0) as u64,
        ];
    }
    Ok(ifaces)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column<T: Copy>(bytes: &[u8]) -> T {
        assert_eq!(bytes.len(), size_of::<T>());
        unsafe { bytes.as_ptr().cast::<T>().read_unaligned() }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn detailed_stats_use_wide_counters_and_match_both_interface_index_and_name() {
        use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_INVALID_DATA};

        let iface = HostInterface {
            name: "test0".to_owned(),
            index: 17,
            speed: 125_000,
            counters: [17; 18],
            ..Default::default()
        };
        let decode = |source| with_interface_stats(vec![iface.clone()], source);
        let primary = decode(Err(ERROR_ACCESS_DENIED)).unwrap();
        assert_eq!(primary[0].counters, iface.counters);
        assert_eq!(primary[0].speed, iface.speed);
        assert_eq!(
            decode(Err(ERROR_OUTOFMEMORY)).err(),
            Some(ERROR_OUTOFMEMORY)
        );

        // Darwin net/if.h and net/if_var.h offsets, independent of libc's
        // types. A preceding address and the variable-length link record
        // exercise the packed routing message walk.
        let mut record = vec![0u8; 180];
        record[..4].copy_from_slice(&[180, 0, 5, 18]);
        record[4] = 0x11; // RTA_DST | RTA_IFP
        record[12] = 17;
        record[16] = 9;
        record[24] = 7;
        for (offset, value) in [
            (48, 10_000_000_000u64),
            (56, 12_000_000_000),
            (64, 12),
            (72, 6_000_000_000),
            (80, 13),
            (96, 1 << 41),
            (104, 1 << 42),
            (112, 42),
            (120, 6),
            (128, 4),
            (136, 5),
        ] {
            record[offset..offset + 8].copy_from_slice(&value.to_ne_bytes());
        }
        record[164..172].copy_from_slice(&[13, 18, 17, 0, 6, 5, 0, 0]);
        record[172..177].copy_from_slice(b"test0");
        let mut dump = vec![4, 0, 5, 12]; // RTM_NEWADDR
        dump.extend_from_slice(&record);
        let observed = decode(Ok(dump)).unwrap();
        let row = &observed[0];
        assert_eq!(row.speed, 10_000_000_000);
        assert_eq!(&row.counters[..6], &[1 << 41, 11_999_999_958, 42, 4, 12, 5]);
        assert_eq!(&row.counters[9..14], &[1 << 42, 5_999_999_994, 6, 7, 13]);
        assert_eq!(row.counters[17], 9);
        let dynamic: NsiNdisIfinfoDynamic = column(&build_ndis_ifinfo_row(row).dynamic);
        assert_eq!(dynamic.in_octets, 1 << 41);
        assert_eq!(dynamic.out_octets, 1 << 42);
        assert_eq!(dynamic.out_discards, 7);

        for (offset, value) in [(12, 23), (166, 19), (176, b'1')] {
            let mut stale = record.clone();
            stale[offset] = value;
            assert_eq!(decode(Ok(stale)).unwrap()[0].counters, iface.counters);
        }
        for (offset, value) in [(0, 0), (0, 159), (0, 181), (2, 6), (164, 17), (169, 6)] {
            let mut malformed = record.clone();
            malformed[offset] = value;
            assert_eq!(decode(Ok(malformed)).err(), Some(ERROR_INVALID_DATA));
        }
    }

    #[test]
    fn ndis_columns_preserve_observed_counters_speed_and_link_state() {
        let mut iface = HostInterface {
            name: "test0".to_owned(),
            index: 17,
            if_type: IF_TYPE_PPP,
            flags: libc::IFF_UP as u32,
            mtu: 1410,
            mac_len: 32,
            mac: std::array::from_fn(|i| (2 * i) as u8),
            ..Default::default()
        };
        let disconnected = build_ndis_ifinfo_row(&iface);
        let dynamic: NsiNdisIfinfoDynamic = column(&disconnected.dynamic);
        assert_eq!((dynamic.xmit_speed, dynamic.rcv_speed), (0, 0));
        assert_eq!(
            (dynamic.flags, dynamic.oper_status, dynamic.media_conn_state),
            (2, 2, 2)
        );
        iface.flags |= libc::IFF_RUNNING as u32;
        iface.speed = 1_234_567;
        iface.counters = std::array::from_fn(|i| 250 + i as u64);
        let row = build_ndis_ifinfo_row(&iface);
        assert_eq!(row.key, iface.luid().to_le_bytes());
        let rw: NsiNdisIfinfoRw = column(&row.rw);
        let stat: NsiNdisIfinfoStatic = column(&row.static_data);
        let dynamic: NsiNdisIfinfoDynamic = column(&row.dynamic);
        assert_eq!(rw.network_guid, network_guid("test0", 17));
        assert_eq!(rw.phys_addr.length, 32);
        assert_eq!(rw.phys_addr.address, iface.mac);
        assert_eq!(stat.if_guid, iface.guid());
        assert_eq!(stat.perm_phys_addr.address, iface.mac);
        assert_eq!((stat.media_type, stat.access_type), (3, 3));
        assert_eq!(
            (dynamic.flags, dynamic.oper_status, dynamic.media_conn_state),
            (0, 1, 1)
        );
        assert_eq!(
            (dynamic.mtu, dynamic.xmit_speed, dynamic.rcv_speed),
            (1410, iface.speed, iface.speed)
        );
        assert_eq!(
            (
                dynamic.in_octets,
                dynamic.in_ucast_pkts,
                dynamic.in_mcast_pkts
            ),
            (250, 251, 252)
        );
        assert_eq!((dynamic.in_discards, dynamic.in_errors), (253, 254));
        assert_eq!(
            (
                dynamic.out_octets,
                dynamic.out_ucast_pkts,
                dynamic.out_mcast_pkts
            ),
            (259, 260, 261)
        );
        assert_eq!((dynamic.out_discards, dynamic.out_errors), (262, 263));
    }

    #[test]
    fn direct_routes_mask_host_bits_and_never_turn_missing_masks_into_default_routes() {
        let mut v6 = "2001:db8:abcd:1234:5678::1"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets();
        let ip6 = |prefix_len, contiguous_mask| HostIpv6 {
            addr: v6,
            scope_id: 0,
            prefix_len,
            contiguous_mask,
        };
        let ifaces = [HostInterface {
            index: 7,
            flags: libc::IFF_UP as u32,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            ipv4: vec![
                HostIpv4 {
                    addr: [192, 0, 2, 100],
                    mask: [255, 255, 255, 192],
                    prefix_len: 26,
                },
                HostIpv4 {
                    addr: [192, 0, 2, 101],
                    mask: [0; 4],
                    prefix_len: 0,
                },
                HostIpv4 {
                    addr: [192, 0, 2, 102],
                    mask: [255, 0, 1, 0],
                    prefix_len: 8,
                },
            ],
            ipv6: vec![ip6(68, true), ip6(0, true), ip6(60, false)],
            ..Default::default()
        }];
        let routes = routes::host_v4_routes(&ifaces, None).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(
            (routes[0].prefix, routes[0].prefix_len),
            ([192, 0, 2, 64], 26)
        );
        v6[8] &= 0xf0;
        v6[9..].fill(0);
        let routes = routes::host_v6_routes(&ifaces, None).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!((routes[0].prefix, routes[0].prefix_len), (v6, 68));
    }
}
