//! Win64 MIB statistics projections from the NSI providers.
//! Adapted from Wine 12.0-rc2 dlls/iphlpapi/iphlpapi_main.c,
//! include/{ipmib,tcpmib,udpmib}.h and include/wine/nsi.h.
//! Copyright (C) 2003, 2006 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::nsi::*;
use std::mem::size_of;

const _: () = assert!(size_of::<NsiIpIcmpstatsDynamic>() == 2 * (2 + 256) * 4);

// Caller chooses the exact column types for this module and table. A zero
// length requests no bytes for that column, per NsiGetAllParameters.
unsafe fn parameters<K, R: Default, D: Default, S: Default>(
    module: &NpiModuleId,
    table: u32,
    key: K,
) -> Result<(R, D, S), u32> {
    let (mut rw, mut dyn_s, mut stat_s) = (R::default(), D::default(), S::default());
    let status = NsiGetAllParameters(
        1,
        module,
        table,
        (&key as *const K).cast(),
        size_of::<K>() as u32,
        (&mut rw as *mut R).cast(),
        size_of::<R>() as u32,
        (&mut dyn_s as *mut D).cast(),
        size_of::<D>() as u32,
        (&mut stat_s as *mut S).cast(),
        size_of::<S>() as u32,
    );
    if status == ERROR_SUCCESS {
        Ok((rw, dyn_s, stat_s))
    } else {
        Err(status)
    }
}

fn ip_module(family: u16) -> NpiModuleId {
    if family == WIN_AF_INET {
        NPI_MS_IPV4_MODULEID
    } else {
        NPI_MS_IPV6_MODULEID
    }
}

pub(super) fn icmp(family: u16) -> Result<NsiIpIcmpstatsDynamic, u32> {
    let (_, dynamic, _): ((), NsiIpIcmpstatsDynamic, ()) =
        unsafe { parameters(&ip_module(family), NSI_IP_ICMPSTATS_TABLE, ())? };
    Ok(dynamic)
}

fn legacy_icmp_row(messages: u32, errors: u32, types: &[u32; 256]) -> [u32; 13] {
    [
        messages, errors, types[3], types[11], types[12], types[4], types[5], types[8], types[0],
        types[13], types[14], types[17], types[18],
    ]
}

pub(super) unsafe fn legacy_icmp(out: *mut u8) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let stats = match icmp(WIN_AF_INET) {
        Ok(value) => value,
        Err(e) => return e,
    };
    // Wine fills MIB_ICMP only when the underlying MIB_ICMP_EX query succeeds.
    let rows = [
        legacy_icmp_row(stats.in_msgs, stats.in_errors, &stats.in_type_counts),
        legacy_icmp_row(stats.out_msgs, stats.out_errors, &stats.out_type_counts),
    ];
    out.cast::<[[u32; 13]; 2]>().write_unaligned(rows);
    ERROR_SUCCESS
}

type IpStats = [u32; MIB_IPSTATS_SIZE / 4];
type TcpStats = [u32; MIB_TCPSTATS_SIZE / 4];
type UdpStats = [u32; MIB_UDPSTATS_SIZE / 4];

fn ip_row(
    dyn_s: NsiIpIpstatsDynamic,
    stat_s: NsiIpIpstatsStatic,
    rw: NsiIpCmptRw,
    cmpt: NsiIpCmptDynamic,
) -> IpStats {
    [
        rw.not_forwarding + 1,
        rw.default_ttl,
        dyn_s.in_recv as u32,
        dyn_s.in_hdr_errs as u32,
        dyn_s.in_addr_errs,
        dyn_s.fwd_dgrams as u32,
        dyn_s.in_unk_protos,
        dyn_s.in_discards,
        dyn_s.in_delivers as u32,
        dyn_s.out_reqs as u32,
        dyn_s.routing_discards,
        dyn_s.out_discards,
        dyn_s.out_no_routes,
        stat_s.reasm_timeout,
        dyn_s.reasm_reqds,
        dyn_s.reasm_oks,
        dyn_s.reasm_fails,
        dyn_s.frag_oks,
        dyn_s.frag_fails,
        dyn_s.frag_creates,
        cmpt.num_ifs,
        cmpt.num_addrs,
        cmpt.num_routes,
    ]
}

pub(super) fn ip(family: u16) -> Result<IpStats, u32> {
    let module = ip_module(family);
    let (_, dyn_s, stat_s): ((), NsiIpIpstatsDynamic, NsiIpIpstatsStatic) =
        unsafe { parameters(&module, NSI_IP_IPSTATS_TABLE, ())? };
    let (mut rw, cmpt, _): (NsiIpCmptRw, NsiIpCmptDynamic, ()) = unsafe {
        parameters(
            &module,
            NSI_IP_COMPARTMENT_TABLE,
            GetCurrentThreadCompartmentId(),
        )?
    };
    if family == WIN_AF_INET6 {
        if let Some(ttl) = admin::ipv6_default_ttl() {
            rw.default_ttl = ttl.into();
        }
    }
    Ok(ip_row(dyn_s, stat_s, rw, cmpt))
}

fn tcp_row(dyn_s: NsiTcpStatsDynamic, stat_s: NsiTcpStatsStatic) -> TcpStats {
    [
        stat_s.rto_algo,
        stat_s.rto_min,
        stat_s.rto_max,
        stat_s.max_conns,
        dyn_s.active_opens,
        dyn_s.passive_opens,
        dyn_s.attempt_fails,
        dyn_s.est_rsts,
        dyn_s.cur_est,
        dyn_s.in_segs as u32,
        dyn_s.out_segs as u32,
        dyn_s.retrans_segs,
        dyn_s.in_errs,
        dyn_s.out_rsts,
        dyn_s.num_conns,
    ]
}

pub(super) fn tcp(family: u16) -> Result<TcpStats, u32> {
    let (_, dyn_s, stat_s): ((), NsiTcpStatsDynamic, NsiTcpStatsStatic) =
        unsafe { parameters(&NPI_MS_TCP_MODULEID, NSI_TCP_STATS_TABLE, family)? };
    Ok(tcp_row(dyn_s, stat_s))
}

fn udp_row(dyn_s: NsiUdpStatsDynamic) -> UdpStats {
    [
        dyn_s.in_dgrams as u32,
        dyn_s.no_ports,
        dyn_s.in_errs,
        dyn_s.out_dgrams as u32,
        dyn_s.num_addrs,
    ]
}

pub(super) fn udp(family: u16) -> Result<UdpStats, u32> {
    let (_, dyn_s, _): ((), NsiUdpStatsDynamic, ()) =
        unsafe { parameters(&NPI_MS_UDP_MODULEID, NSI_UDP_STATS_TABLE, family)? };
    Ok(udp_row(dyn_s))
}

// All four Ex APIs take a DWORD family, validate before touching memory,
// and clear the output for a valid request even if the NSI query fails.
pub(super) unsafe fn write<T: Copy>(
    out: *mut u8,
    family: u32,
    query: impl FnOnce(u16) -> Result<T, u32>,
) -> u32 {
    if out.is_null() || ![WIN_AF_INET as u32, WIN_AF_INET6 as u32].contains(&family) {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_bytes(0, size_of::<T>());
    match query(family as u16) {
        Err(e) => e,
        Ok(value) => {
            out.cast::<T>().write_unaligned(value);
            ERROR_SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_validate_full_dword_family_and_keep_error_writes_in_bounds() {
        unsafe {
            let mut raw = [0x55u8; 2066];
            let out = raw.as_mut_ptr().add(1);
            for family in [0, 1, 24, 0x1_0002, u32::MAX] {
                assert_eq!(GetIcmpStatisticsEx(out, family), ERROR_INVALID_PARAMETER);
                assert_eq!(GetIpStatisticsEx(out, family), ERROR_INVALID_PARAMETER);
                assert_eq!(GetTcpStatisticsEx(out, family), ERROR_INVALID_PARAMETER);
                assert_eq!(GetUdpStatisticsEx(out, family), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(
                GetIcmpStatistics(std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetIpStatistics(std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetTcpStatistics(std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetUdpStatistics(std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(raw, [0x55; 2066]);
            assert_eq!(
                write::<TcpStats>(out, 2, |_| Err(err::ERROR_ACCESS_DENIED)),
                err::ERROR_ACCESS_DENIED
            );
            assert_eq!(raw[0], 0x55);
            assert_eq!(&raw[1..61], &[0; 60]);
            assert_eq!(raw[61], 0x55);
            assert_eq!(write(out, 23, |af| Ok([af as u32, 1, 2, 3, 4])), 0);
            assert_eq!(out.cast::<UdpStats>().read_unaligned(), [23, 1, 2, 3, 4]);
        }
    }

    #[test]
    fn icmp_legacy_and_ex_fields_use_distinct_layouts() {
        let types = std::array::from_fn(|i| i as u32 + 20);
        let legacy = legacy_icmp_row(9, 2, &types);
        assert_eq!(legacy, [9, 2, 23, 31, 32, 24, 25, 28, 20, 33, 34, 37, 38]);
        let mut raw = [0xadu8; 2066];
        unsafe {
            let out = raw.as_mut_ptr().add(1);
            let status = write(out, 2, |_| {
                Ok(NsiIpIcmpstatsDynamic {
                    in_msgs: 1,
                    in_errors: 2,
                    in_type_counts: types,
                    out_msgs: 3,
                    out_errors: 4,
                    out_type_counts: types,
                })
            });
            assert_eq!(status, 0);
            let words = out.cast::<[u32; 516]>().read_unaligned();
            assert_eq!(&words[..3], &[1, 2, 20]);
            assert_eq!(&words[258..261], &[3, 4, 20]);
            assert_eq!(words[515], 275);
        }
        assert_eq!((raw[0], raw[2065]), (0xad, 0xad));
    }

    #[test]
    fn nsi_fields_project_to_win64_mib_statistics_in_wire_order() {
        let ip = ip_row(
            NsiIpIpstatsDynamic {
                in_recv: 0x1_0000_0003,
                in_hdr_errs: 4,
                in_addr_errs: 5,
                fwd_dgrams: 6,
                in_unk_protos: 7,
                in_discards: 8,
                in_delivers: 9,
                out_reqs: 10,
                routing_discards: 11,
                out_discards: 12,
                out_no_routes: 13,
                reasm_reqds: 15,
                reasm_oks: 16,
                reasm_fails: 17,
                frag_oks: 18,
                frag_fails: 19,
                frag_creates: 20,
                ..Default::default()
            },
            NsiIpIpstatsStatic { reasm_timeout: 14 },
            NsiIpCmptRw {
                default_ttl: 2,
                ..Default::default()
            },
            NsiIpCmptDynamic {
                num_ifs: 21,
                num_addrs: 22,
                num_routes: 23,
                ..Default::default()
            },
        );
        assert_eq!(ip, std::array::from_fn(|i| i as u32 + 1));
        let tcp = tcp_row(
            NsiTcpStatsDynamic {
                active_opens: 5,
                passive_opens: 6,
                attempt_fails: 7,
                est_rsts: 8,
                cur_est: 9,
                in_segs: 0x1_0000_000a,
                out_segs: 11,
                retrans_segs: 12,
                in_errs: 13,
                out_rsts: 14,
                num_conns: 15,
                ..Default::default()
            },
            NsiTcpStatsStatic {
                rto_algo: 1,
                rto_min: 2,
                rto_max: 3,
                max_conns: 4,
                unk: 0,
            },
        );
        assert_eq!(tcp, std::array::from_fn(|i| i as u32 + 1));
        assert_eq!(
            udp_row(NsiUdpStatsDynamic {
                in_dgrams: 1,
                no_ports: 2,
                in_errs: 3,
                out_dgrams: 0x1_0000_0004,
                num_addrs: 5,
                ..Default::default()
            }),
            [1, 2, 3, 4, 5]
        );
    }
}
