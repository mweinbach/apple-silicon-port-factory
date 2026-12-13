//! Darwin protocol counters for the read-only NSI statistics tables.
//! Adapted from Wine 12.0-rc2 dlls/nsiproxy.sys/{ip,tcp,udp}.c and
//! include/wine/nsi.h. Copyright (C) 2003, 2006, 2011 Juan Lang,
//! 2007 TransGaming Technologies Inc. and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::types::err::ERROR_INVALID_DATA;

// Only the prefix required by the SDK layout is decoded. Kernels append new
// counters and may deny these queries. Never publish a zero table on failure.
fn words32<const N: usize>(raw: &[u8]) -> Result<[u32; N], u32> {
    if raw.len() < size_of::<[u32; N]>() {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(unsafe { raw.as_ptr().cast::<[u32; N]>().read_unaligned() })
}

fn words64<const N: usize>(raw: &[u8]) -> Result<[u64; N], u32> {
    if raw.len() < size_of::<[u64; N]>() {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(unsafe { raw.as_ptr().cast::<[u64; N]>().read_unaligned() })
}

fn sum(data: &[u32]) -> u32 {
    data.iter().copied().fold(0, u32::wrapping_add)
}

fn icmp_histograms(counters: &[u32], types: usize, nd_errors: u32) -> NsiIpIcmpstatsDynamic {
    // Both Darwin structures have 3 output counters, an output histogram,
    // 4 input errors, a reflection counter, then the input histogram.
    let input = &counters[8 + types..8 + types * 2];
    let output = &counters[3..3 + types];
    let in_errors = sum(&counters[3 + types..7 + types]).wrapping_add(nd_errors);
    let out_errors = sum(&counters[1..3]);
    let mut stats = NsiIpIcmpstatsDynamic {
        in_msgs: sum(input).wrapping_add(in_errors),
        in_errors,
        out_msgs: sum(output).wrapping_add(out_errors),
        out_errors,
        ..Default::default()
    };
    // ICMP type numbers on the wire index the Windows histograms directly.
    stats.in_type_counts[..types].copy_from_slice(input);
    stats.out_type_counts[..types].copy_from_slice(output);
    stats
}

fn decode_icmp(raw: &[u8], ipv4: bool) -> Result<NsiIpIcmpstatsDynamic, u32> {
    if ipv4 {
        // netinet/icmp_var.h: ICMP_MAXTYPE = 40, icps_inhist at word 49.
        Ok(icmp_histograms(&words32::<90>(raw)?, 41, 0))
    } else {
        // netinet/icmp6.h: icp6s_inhist[256], then icp6s_nd_toomanyopt.
        let words = words64::<521>(raw)?.map(|n| n as u32);
        Ok(icmp_histograms(&words, 256, words[520]))
    }
}

pub(super) fn icmp(ipv4: bool) -> Result<NsiIpIcmpstatsDynamic, u32> {
    let mib = if ipv4 {
        [libc::CTL_NET, libc::PF_INET, libc::IPPROTO_ICMP, 2] // ICMPCTL_STATS
    } else {
        [libc::CTL_NET, libc::PF_INET6, libc::IPPROTO_ICMPV6, 1] // ICMPV6CTL_STATS
    };
    decode_icmp(&sysctl_query(mib)?, ipv4)
}

fn decode_ipv4(raw: &[u8]) -> Result<(NsiIpIpstatsDynamic, NsiIpIpstatsStatic), u32> {
    // netinet/ip_var.h, struct ipstat through ips_badaddr.
    let s = words32::<29>(raw)?;
    let dyn_s = NsiIpIpstatsDynamic {
        in_recv: s[0] as u64,
        in_hdr_errs: sum(&[s[4], s[1], s[2], s[5], s[23], s[21]]) as u64,
        in_addr_errs: sum(&[s[11], s[28], s[26]]),
        fwd_dgrams: s[9] as u64,
        in_unk_protos: s[13],
        in_discards: s[7],
        in_delivers: s[14] as u64,
        out_reqs: s[15] as u64,
        out_discards: s[16],
        out_no_routes: s[22],
        reasm_reqds: s[6],
        reasm_oks: s[17],
        reasm_fails: s[6].wrapping_sub(s[17]),
        frag_oks: s[18],
        frag_fails: s[20],
        frag_creates: s[19],
        ..Default::default()
    };
    // Wine's BSD provider projects ips_fragtimeout into ReasmTimeout.
    Ok((
        dyn_s,
        NsiIpIpstatsStatic {
            reasm_timeout: s[8],
        },
    ))
}

fn decode_ipv6(raw: &[u8]) -> Result<(NsiIpIpstatsDynamic, NsiIpIpstatsStatic), u32> {
    // Apple's SDK omits ip6_var.h. Use Wine's __APPLE__ ip6stat layout:
    // 24 counters, 256 next-header entries, 35 mbuf counters, 3 more counters.
    let s = words64::<318>(raw)?;
    let dyn_s = NsiIpIpstatsDynamic {
        in_recv: s[0],
        in_hdr_errs: [s[1], s[2], s[20], s[18], s[315], s[317]]
            .into_iter()
            .fold(0, u64::wrapping_add),
        in_addr_errs: sum(&[s[8] as u32, s[22] as u32, s[23] as u32]),
        fwd_dgrams: s[7],
        in_discards: s[4] as u32,
        in_delivers: s[10],
        out_reqs: s[11],
        out_discards: s[12] as u32,
        out_no_routes: s[19] as u32,
        reasm_reqds: s[3] as u32,
        reasm_oks: s[13] as u32,
        reasm_fails: s[3].wrapping_sub(s[13]) as u32,
        frag_oks: s[15] as u32,
        frag_fails: s[17] as u32,
        frag_creates: s[16] as u32,
        ..Default::default()
    };
    Ok((
        dyn_s,
        NsiIpIpstatsStatic {
            reasm_timeout: s[5] as u32,
        },
    ))
}

pub(super) fn ip(ipv4: bool) -> Result<(NsiIpIpstatsDynamic, NsiIpIpstatsStatic), u32> {
    if ipv4 {
        // IPCTL_STATS
        decode_ipv4(&sysctl_query([
            libc::CTL_NET,
            libc::PF_INET,
            libc::IPPROTO_IP,
            12,
        ])?)
    } else {
        // IPV6CTL_STATS
        decode_ipv6(&sysctl_query([
            libc::CTL_NET,
            libc::PF_INET6,
            libc::IPPROTO_IPV6,
            6,
        ])?)
    }
}

fn decode_tcp(raw: &[u8]) -> Result<(NsiTcpStatsDynamic, NsiTcpStatsStatic), u32> {
    // netinet/tcp_var.h, struct tcpstat through tcps_rcvshort.
    let s = words32::<32>(raw)?;
    let dyn_s = NsiTcpStatsDynamic {
        active_opens: s[0],
        passive_opens: s[1],
        attempt_fails: s[4],
        est_rsts: s[3],
        in_segs: s[25] as u64,
        out_segs: s[15].wrapping_sub(s[18]) as u64,
        retrans_segs: s[18],
        out_rsts: s[24].wrapping_sub(s[5]),
        in_errs: sum(&s[28..32]),
        num_conns: s[2],
        ..Default::default()
    };
    // Wine's Darwin TCPTV_MIN, TCPTV_REXMTMAX and variable connection limit.
    let stat_s = NsiTcpStatsStatic {
        rto_algo: 4, // MIB_TCP_RTO_VANJ
        rto_min: 2,
        rto_max: 128,
        max_conns: u32::MAX,
        unk: 0,
    };
    Ok((dyn_s, stat_s))
}

fn decode_udp(raw: &[u8]) -> Result<NsiUdpStatsDynamic, u32> {
    // netinet/udp_var.h, struct udpstat through udps_opackets.
    let s = words32::<10>(raw)?;
    Ok(NsiUdpStatsDynamic {
        in_dgrams: s[0] as u64,
        no_ports: s[4],
        in_errs: sum(&[s[1], s[2], s[6], s[3]]),
        out_dgrams: s[9] as u64,
        ..Default::default()
    })
}

// As in Wine's BSD backend, Darwin exposes aggregate TCP and UDP counters
// for the two families together. Only guest endpoint counts are separable.
pub(super) fn tcp() -> Result<Vec<TableRow>, u32> {
    let mib = [libc::CTL_NET, libc::PF_INET, libc::IPPROTO_TCP, 4]; // TCPCTL_STATS
    let (dyn_s, stat_s) = decode_tcp(&sysctl_query(mib)?)?;
    Ok([2u16, 23]
        .into_iter()
        .zip(endpoints::counts(true)?)
        .map(|(af, cur_est)| TableRow {
            key: af.to_ne_bytes().to_vec(),
            rw: Vec::new(),
            dynamic: struct_to_bytes(&NsiTcpStatsDynamic { cur_est, ..dyn_s }),
            static_data: struct_to_bytes(&stat_s),
        })
        .collect())
}

pub(super) fn udp() -> Result<Vec<TableRow>, u32> {
    let mib = [libc::CTL_NET, libc::PF_INET, libc::IPPROTO_UDP, 2]; // UDPCTL_STATS
    let dyn_s = decode_udp(&sysctl_query(mib)?)?;
    Ok([2u16, 23]
        .into_iter()
        .zip(endpoints::counts(false)?)
        .map(|(af, num_addrs)| TableRow {
            key: af.to_ne_bytes().to_vec(),
            rw: Vec::new(),
            dynamic: struct_to_bytes(&NsiUdpStatsDynamic { num_addrs, ..dyn_s }),
            static_data: Vec::new(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw32(words: &[u32]) -> Vec<u8> {
        std::iter::once(0xcc)
            .chain(words.iter().flat_map(|x| x.to_ne_bytes()))
            .collect()
    }

    fn raw64(words: &[u64]) -> Vec<u8> {
        std::iter::once(0xcc)
            .chain(words.iter().flat_map(|x| x.to_ne_bytes()))
            .collect()
    }

    #[test]
    fn darwin_icmp_histograms_count_errors_and_truncate_large_counters() {
        let mut v4 = [0; 90];
        v4[1] = 4;
        v4[2] = 5;
        v4[3 + 8] = 17;
        v4[44..48].copy_from_slice(&[1, 2, 3, 4]);
        v4[49] = 12;
        v4[49 + 40] = 7;
        let counters = raw32(&v4);
        assert_eq!(
            decode_icmp(&counters[2..], true).err(),
            Some(ERROR_INVALID_DATA)
        );
        let s = decode_icmp(&counters[1..], true).unwrap();
        assert_eq!((s.in_msgs, s.in_errors, s.in_type_counts[0]), (29, 10, 12));
        assert_eq!(
            (s.out_msgs, s.out_errors, s.out_type_counts[8]),
            (26, 9, 17)
        );
        assert_eq!(s.in_type_counts[41], 0);
        let mut v6 = [0; 521];
        v6[2] = 4;
        v6[3 + 128] = 0x1_0000_0012;
        v6[259] = 2;
        v6[264 + 129] = 0x1_0000_0005;
        v6[520] = 3;
        let counters = raw64(&v6);
        assert_eq!(
            decode_icmp(&counters[2..], false).err(),
            Some(ERROR_INVALID_DATA)
        );
        let s = decode_icmp(&counters[1..], false).unwrap();
        assert_eq!((s.in_msgs, s.in_errors, s.in_type_counts[129]), (10, 5, 5));
        assert_eq!(
            (s.out_msgs, s.out_errors, s.out_type_counts[128]),
            (22, 4, 18)
        );
    }

    #[test]
    fn darwin_ip_stats_use_family_specific_layouts_and_reject_short_buffers() {
        let mut v4: [u32; 29] = std::array::from_fn(|i| i as u32);
        v4[0] = 4000;
        v4[6] = 43;
        let counters = raw32(&v4);
        assert_eq!(decode_ipv4(&counters[2..]).err(), Some(ERROR_INVALID_DATA));
        let (s, fixed) = decode_ipv4(&counters[1..]).unwrap();
        assert_eq!((s.in_recv, s.in_hdr_errs, s.in_addr_errs), (4000, 56, 65));
        assert_eq!(
            (
                s.reasm_reqds,
                s.reasm_oks,
                s.reasm_fails,
                fixed.reasm_timeout
            ),
            (43, 17, 26, 8)
        );
        assert_eq!((s.frag_oks, s.frag_fails, s.frag_creates), (18, 20, 19));
        let mut v6: [u64; 318] = std::array::from_fn(|i| i as u64);
        v6[0] = 0x1_0000_0000;
        v6[3] = 24;
        let counters = raw64(&v6);
        assert_eq!(decode_ipv6(&counters[2..]).err(), Some(ERROR_INVALID_DATA));
        let (s, fixed) = decode_ipv6(&counters[1..]).unwrap();
        assert_eq!(
            (s.in_recv, s.in_hdr_errs, s.in_addr_errs),
            (0x1_0000_0000, 673, 53)
        );
        assert_eq!(
            (
                s.reasm_reqds,
                s.reasm_oks,
                s.reasm_fails,
                fixed.reasm_timeout
            ),
            (24, 13, 11, 5)
        );
        assert_eq!((s.frag_oks, s.frag_fails, s.frag_creates), (15, 17, 16));
    }

    #[test]
    fn darwin_transport_stats_wrap_at_counter_width_and_honor_offsets() {
        let words: [u32; 32] = std::array::from_fn(|i| i as u32);
        let counters = raw32(&words);
        assert_eq!(decode_tcp(&counters[2..]).err(), Some(ERROR_INVALID_DATA));
        let (s, fixed) = decode_tcp(&counters[1..]).unwrap();
        assert_eq!(
            (
                fixed.rto_algo,
                fixed.rto_min,
                fixed.rto_max,
                fixed.max_conns
            ),
            (4, 2, 128, u32::MAX)
        );
        assert_eq!(
            (s.active_opens, s.passive_opens, s.attempt_fails, s.est_rsts),
            (0, 1, 4, 3)
        );
        assert_eq!(
            (s.in_segs, s.out_segs, s.retrans_segs),
            (25, 0xffff_fffd, 18)
        );
        assert_eq!((s.out_rsts, s.in_errs, s.num_conns), (19, 118, 2));
        assert_eq!(decode_udp(&counters[1..40]).err(), Some(ERROR_INVALID_DATA));
        let s = decode_udp(&counters[1..]).unwrap();
        assert_eq!(
            (s.in_dgrams, s.no_ports, s.in_errs, s.out_dgrams),
            (0, 4, 12, 9)
        );
    }
}
