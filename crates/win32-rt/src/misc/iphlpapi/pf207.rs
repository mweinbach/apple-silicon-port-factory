//! Process-local IPv4 packet-filter operations, offline packet evaluation,
//! statistics, and logging for the 11 remaining `iphlpapi.dll` `_Pf*` exports:
//! - `_PfAddFiltersToInterface@24`
//! - `_PfAddGlobalFilterToInterface@8`
//! - `_PfDeleteLog@0`
//! - `_PfGetInterfaceStatistics@16`
//! - `_PfMakeLog@4`
//! - `_PfRebindFilters@8`
//! - `_PfRemoveFilterHandles@12`
//! - `_PfRemoveFiltersFromInterface@20`
//! - `_PfRemoveGlobalFilterFromInterface@8`
//! - `_PfSetLogBuffer@28`
//! - `_PfTestPacket@20`
//!
//! # ABI and behavioral evidence
//! - Win64 LLP64 struct layouts and constants verified against SDK `fltdefs.h`:
//!   - `PF_FILTER_DESCRIPTOR`: 64 bytes (`0x40`, `SrcAddr` at `+0x10`, `dwProtocol` at `+0x30`, ports at `+0x38..+0x40`)
//!   - `PF_FILTER_STATS`: 72 bytes (`0x48`, `dwNumPacketsFiltered` at `+0x00`, `info` at `+0x08`)
//!   - `PF_INTERFACE_STATS`: 152 bytes (`0x98`, 80-byte (`0x50`) header before `FilterInfo[1]`, `liSYN` at `+0x38`)
//!   - `PF_LATEBIND_INFO`: 24 bytes (`0x18`, three 8-byte `PBYTE` pointers)
//!   - `PFLOGFRAME`: 40 bytes (`0x28`, 32-byte (`0x20`) header before `bPacketData[1]`)
//! - User-mode validation, error codes, and marshaling verified read-only against
//!   historical Microsoft Server 2003 SP2 `iphlpapi.dll` (`5.2.3790.3959`, MSDL
//!   `45D70A6C1a000`, SHA-256 `b06bd927f69fb96f0e75387999a66e4ddccbdf52c0bd4240f89b80275d067afb`)
//!   with matched `iphlpapi.pdb` (`0866A81A177C468996BF120F8C3E1FCE2`):
//!   - `InterfaceContainer::SetLogBuffer` (`0x105fc`): `< 0x28` -> `ERROR_INSUFFICIENT_BUFFER` (`122`),
//!     8-byte buffer/size alignment -> `ERROR_MAPPED_ALIGNMENT` (`1132`), threshold/entries bounds ->
//!     `ERROR_INVALID_PARAMETER` (`87`), missing log -> `ERROR_INVALID_HANDLE` (`6`).
//!   - `InterfaceContainer::MakeLog` (`0x115d1`): duplicate log -> `ERROR_ALREADY_ASSIGNED` (`85`).
//!   - `InterfaceContainer::DeleteLog` (`0x1072f`): missing log -> `ERROR_INVALID_HANDLE` (`6`).
//!   - `PacketFilterInterface::_SetFilterBlock` (`0x10fe1`): zero total filters ->
//!     `PFERROR_NO_FILTERS_GIVEN` (`23001`).
//!   - `PacketFilterInterface::GetStatistics` (`0x11290`): sub-header buffer ->
//!     `PFERROR_BUFFER_TOO_SMALL` (`23002`); header-sized but short for filters -> writes header +
//!     returns `ERROR_INSUFFICIENT_BUFFER` (`122`); packs 16-byte IPv4 address/mask blocks after
//!     `FilterInfo[]`.
//!   - `_PfTestPacket@20` (`0x103a9`) & `PacketFilterInterface::TestPacket` (`0x10c1a`):
//!     both handles NULL -> `PF_ACTION_FORWARD`; identical non-NULL in/out -> `ERROR_INVALID_PARAMETER`;
//!     `cBytes > 0xFFFF` -> `ERROR_INVALID_PARAMETER`.
//! - Packet matching semantics verified read-only against retail Microsoft x64
//!   `ipfltdrv.sys` (`10.0.19041.1`, MSDL `1EF9C95821000`, SHA-256
//!   `5028edaf3873df9af0ecf1d87eabff04decf1411b32c70d3658eb477e9908bfb`):
//!   - `MakeFilterInfo` (`0x05770`, `0x0b253..0x0b36f`), `MatchFilterp` (`0x010d0`),
//!     `LookForFilter` (`0x01ca8`, `0x09c20`), `UpdateLateBoundFilter` (`0x0d5c0`),
//!     `AddGlobalFilterToInterface` (`0x04124`), and `IOCTL 0x124010` (`0x037a1..0x03a48`):
//!     - `FD_FLAGS_NOSYN` (`0x1`) matches TCP packets with ACK (`0x10`) or RST (`0x04`) set.
//!     - TCP/UDP port matching: `wPort == 0` is wildcard; `wPortHighRange != 0` compares host-order
//!       range `wPort <= ntohs(pkt_port) <= wPortHighRange`; `wPortHighRange == 0` matches raw
//!       network-order `wPort == wire_u16_le`.
//!     - ICMP type/code: low byte of `wSrcPort` / `wDstPort` with `0xFF` wildcards.
//!     - `LB_*` late-bind flag precedence matches `UpdateLateBoundFilter`.
//!     - `cBytes < 20` / `< ihl` / `< ip_total_len` returns `ERROR_INSUFFICIENT_BUFFER` (`122`).
//!
//! # Safety and scope boundaries
//! - Strictly offline, process-local packet evaluation and logging; zero host network
//!   changes, zero host sockets, and zero host traffic.
//! - Retained log buffers require a private, writable guest reservation. Each log
//!   write checks the reservation generation and permissions under the VM lock.

use super::pf::{
    with_engine, CachedTransport, FragCacheEntry, FragCacheKey, PfFilter, PfInterface, PfLog,
    PfLogBuffer, ERROR_ALREADY_ASSIGNED, ERROR_IPV6_NOT_IMPLEMENTED, ERROR_MAPPED_ALIGNMENT,
    MAX_FILTERS_PER_IFACE, MAX_FRAG_CACHE_ENTRIES, PFERROR_BUFFER_TOO_SMALL,
    PFERROR_NO_FILTERS_GIVEN, PFERROR_NO_PF_INTERFACE, PF_ACTION_DROP, PF_ACTION_FORWARD, PF_IPV4,
    PF_IPV6,
};
use super::{align_up, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use crate::misc::mswsock::storage::{read, readable, writable};
use crate::types::{err, BOOL, EPOCH_DIFF_100NS, FALSE, HANDLE};
use std::sync::Arc;

const GF_FRAGMENTS: u32 = 2;
const GF_STRONGHOST: u32 = 8;
const GF_FRAGCACHE: u32 = 9;

const FILTER_PROTO_ANY: u32 = 0;
const FILTER_PROTO_ICMP: u32 = 1;
const FILTER_PROTO_TCP: u32 = 6;
const FILTER_PROTO_UDP: u32 = 17;

const FILTER_ICMP_TYPE_ANY: u8 = 0xff;
const FILTER_ICMP_CODE_ANY: u8 = 0xff;

const FD_FLAGS_NOSYN: u32 = 0x1;

const LB_SRC_ADDR_USE_SRCADDR_FLAG: u32 = 0x0000_0001;
const LB_SRC_ADDR_USE_DSTADDR_FLAG: u32 = 0x0000_0002;
const LB_DST_ADDR_USE_SRCADDR_FLAG: u32 = 0x0000_0004;
const LB_DST_ADDR_USE_DSTADDR_FLAG: u32 = 0x0000_0008;
const LB_SRC_MASK_LATE_FLAG: u32 = 0x0000_0010;
const LB_DST_MASK_LATE_FLAG: u32 = 0x0000_0020;
const LB_ALL_FLAGS: u32 = 0x0000_003F;

const PFFT_FILTER: u32 = 1;
const PFFT_FRAG: u32 = 2;
const PFFT_SPOOF: u32 = 3;

const PF_FILTER_DESCRIPTOR_SIZE: usize = 0x40;
const PF_FILTER_STATS_SIZE: usize = 0x48;
const PF_INTERFACE_STATS_HEADER_SIZE: usize = 0x50;
const PF_FILTER_ADDR_BLOCK_SIZE: usize = 0x10;
const PF_PER_FILTER_STATS_BYTES: usize = PF_FILTER_STATS_SIZE + PF_FILTER_ADDR_BLOCK_SIZE;
const PF_LATEBIND_INFO_SIZE: usize = 0x18;
const PFLOGFRAME_HEADER_SIZE: usize = 0x20;
const PFLOGFRAME_MIN_SIZE: usize = 0x28;

const PF_STATS_FLAG_BOUND: u32 = 0x01;
const PF_STATS_FLAG_FRAGMENTS: u32 = 0x02;
const PF_STATS_FLAG_STRONGHOST: u32 = 0x04;
const PF_STATS_FLAG_FRAGCACHE: u32 = 0x08;
const PF_STATS_FLAG_LOG_ENABLED: u32 = 0x10;

const MAX_FILTERS_PER_CALL: u32 = 256;
const MAX_PACKET_BYTES: u32 = 0xFFFF;
const MAX_LOG_PAYLOAD_CAPTURE: usize = 64;

#[derive(Clone, Debug)]
struct ParsedFilter {
    flags: u32,
    rule: u32,
    src_addr: [u8; 4],
    src_mask: [u8; 4],
    dst_addr: [u8; 4],
    dst_mask: [u8; 4],
    protocol: u32,
    late_bound: u32,
    src_port: u16,
    dst_port: u16,
    src_port_high: u16,
    dst_port_high: u16,
}

impl ParsedFilter {
    fn into_live(self, handle: usize) -> PfFilter {
        PfFilter {
            handle,
            flags: self.flags,
            rule: self.rule,
            src_addr: self.src_addr,
            src_mask: self.src_mask,
            dst_addr: self.dst_addr,
            dst_mask: self.dst_mask,
            protocol: self.protocol,
            late_bound: self.late_bound,
            src_port: self.src_port,
            dst_port: self.dst_port,
            src_port_high: self.src_port_high,
            dst_port_high: self.dst_port_high,
            packets_filtered: 0,
        }
    }

    fn matches_live(&self, live: &PfFilter, require_rule: bool) -> bool {
        (!require_rule || live.rule == self.rule)
            && live.flags == self.flags
            && live.src_addr == self.src_addr
            && live.src_mask == self.src_mask
            && live.dst_addr == self.dst_addr
            && live.dst_mask == self.dst_mask
            && live.protocol == self.protocol
            && live.late_bound == self.late_bound
            && live.src_port == self.src_port
            && live.dst_port == self.dst_port
            && live.src_port_high == self.src_port_high
            && live.dst_port_high == self.dst_port_high
    }
}

unsafe fn read_filter_descriptors(ptr: *const u8, count: u32) -> Result<Vec<ParsedFilter>, u32> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_FILTERS_PER_CALL {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let byte_len = count
        .checked_mul(PF_FILTER_DESCRIPTOR_SIZE as u32)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if readable(ptr, byte_len).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let mut parsed = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = ptr.add(i * PF_FILTER_DESCRIPTOR_SIZE);
        let flags = base.add(0x00).cast::<u32>().read_unaligned();
        if flags & !FD_FLAGS_NOSYN != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let rule = base.add(0x04).cast::<u32>().read_unaligned();
        let pfat_type = base.add(0x08).cast::<u32>().read_unaligned();
        match pfat_type {
            PF_IPV4 => {}
            PF_IPV6 => return Err(ERROR_IPV6_NOT_IMPLEMENTED),
            _ => return Err(ERROR_INVALID_PARAMETER),
        }

        let src_addr_ptr = base.add(0x10).cast::<usize>().read_unaligned() as *const [u8; 4];
        let src_mask_ptr = base.add(0x18).cast::<usize>().read_unaligned() as *const [u8; 4];
        let dst_addr_ptr = base.add(0x20).cast::<usize>().read_unaligned() as *const [u8; 4];
        let dst_mask_ptr = base.add(0x28).cast::<usize>().read_unaligned() as *const [u8; 4];

        let src_addr = read(src_addr_ptr).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let src_mask = read(src_mask_ptr).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let dst_addr = read(dst_addr_ptr).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let dst_mask = read(dst_mask_ptr).map_err(|_| ERROR_INVALID_PARAMETER)?;

        let protocol = base.add(0x30).cast::<u32>().read_unaligned();
        if protocol > 0xFF {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let late_bound = base.add(0x34).cast::<u32>().read_unaligned();
        if late_bound & !LB_ALL_FLAGS != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }

        let src_port = base.add(0x38).cast::<u16>().read_unaligned();
        let dst_port = base.add(0x3A).cast::<u16>().read_unaligned();
        let src_port_high = base.add(0x3C).cast::<u16>().read_unaligned();
        let dst_port_high = base.add(0x3E).cast::<u16>().read_unaligned();

        if protocol == FILTER_PROTO_TCP || protocol == FILTER_PROTO_UDP {
            if src_port_high != 0 && (src_port == 0 || src_port > src_port_high) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            if dst_port_high != 0 && (dst_port == 0 || dst_port > dst_port_high) {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }

        parsed.push(ParsedFilter {
            flags,
            rule,
            src_addr,
            src_mask,
            dst_addr,
            dst_mask,
            protocol,
            late_bound,
            src_port,
            dst_port,
            src_port_high,
            dst_port_high,
        });
    }
    Ok(parsed)
}

fn now_filetime() -> i64 {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = (dur.as_secs() as u128)
        .saturating_mul(10_000_000)
        .saturating_add((dur.subsec_nanos() / 100) as u128)
        .saturating_add(EPOCH_DIFF_100NS as u128);
    ticks.min(i64::MAX as u128) as i64
}

fn masked_eq(addr: [u8; 4], filter: [u8; 4], mask: [u8; 4]) -> bool {
    for i in 0..4 {
        if (addr[i] & mask[i]) != (filter[i] & mask[i]) {
            return false;
        }
    }
    true
}

fn port_matches(low: u16, high: u16, pkt_wire: u16) -> bool {
    if low == 0 {
        return true;
    }
    if high != 0 {
        // ipfltdrv.sys LookForFilter (0x1c0009c3b): range endpoints are host byte order.
        let pkt_host = u16::from_be(pkt_wire);
        pkt_host >= low && pkt_host <= high
    } else {
        // ipfltdrv.sys MakeFilterInfo + LookForFilter: single port with HighRange == 0
        // matches raw network-order u16 (LE representation of wire bytes).
        pkt_wire == low
    }
}

fn extract_transport(proto: u8, payload: &[u8]) -> CachedTransport {
    match proto as u32 {
        FILTER_PROTO_TCP => {
            let has_ports = payload.len() >= 4;
            let (src_port_wire, dst_port_wire) = if has_ports {
                (
                    u16::from_le_bytes([payload[0], payload[1]]),
                    u16::from_le_bytes([payload[2], payload[3]]),
                )
            } else {
                (0, 0)
            };
            let (tcp_established, tcp_pure_syn) = if payload.len() >= 20 {
                let flags = payload[13];
                // ipfltdrv.sys MatchFilterp (0x1c0001259): ACK (0x10) or RST (0x04) marks established.
                (
                    (flags & 0x14) != 0,
                    (flags & 0x02) != 0 && (flags & 0x10) == 0,
                )
            } else {
                (false, false)
            };
            CachedTransport {
                src_port_wire,
                dst_port_wire,
                tcp_established,
                tcp_pure_syn,
                icmp_type: 0,
                icmp_code: 0,
                has_ports,
                has_icmp: false,
            }
        }
        FILTER_PROTO_UDP => {
            let has_ports = payload.len() >= 4;
            let (src_port_wire, dst_port_wire) = if has_ports {
                (
                    u16::from_le_bytes([payload[0], payload[1]]),
                    u16::from_le_bytes([payload[2], payload[3]]),
                )
            } else {
                (0, 0)
            };
            CachedTransport {
                src_port_wire,
                dst_port_wire,
                tcp_established: false,
                tcp_pure_syn: false,
                icmp_type: 0,
                icmp_code: 0,
                has_ports,
                has_icmp: false,
            }
        }
        FILTER_PROTO_ICMP => {
            let has_icmp = payload.len() >= 2;
            let (icmp_type, icmp_code) = if has_icmp {
                (payload[0], payload[1])
            } else {
                (0, 0)
            };
            CachedTransport {
                src_port_wire: 0,
                dst_port_wire: 0,
                tcp_established: false,
                tcp_pure_syn: false,
                icmp_type,
                icmp_code,
                has_ports: false,
                has_icmp,
            }
        }
        _ => CachedTransport {
            src_port_wire: 0,
            dst_port_wire: 0,
            tcp_established: false,
            tcp_pure_syn: false,
            icmp_type: 0,
            icmp_code: 0,
            has_ports: false,
            has_icmp: false,
        },
    }
}

fn filter_matches_packet(
    filter: &PfFilter,
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    proto: u8,
    transport: &CachedTransport,
) -> bool {
    if !masked_eq(src_ip, filter.src_addr, filter.src_mask)
        || !masked_eq(dst_ip, filter.dst_addr, filter.dst_mask)
    {
        return false;
    }
    if filter.protocol == FILTER_PROTO_ANY {
        return true;
    }
    if filter.protocol != proto as u32 {
        return false;
    }
    match filter.protocol {
        FILTER_PROTO_TCP => {
            if filter.flags & FD_FLAGS_NOSYN != 0 && !transport.tcp_established {
                return false;
            }
            if (filter.src_port != 0 || filter.dst_port != 0) && !transport.has_ports {
                return false;
            }
            port_matches(
                filter.src_port,
                filter.src_port_high,
                transport.src_port_wire,
            ) && port_matches(
                filter.dst_port,
                filter.dst_port_high,
                transport.dst_port_wire,
            )
        }
        FILTER_PROTO_UDP => {
            if (filter.src_port != 0 || filter.dst_port != 0) && !transport.has_ports {
                return false;
            }
            port_matches(
                filter.src_port,
                filter.src_port_high,
                transport.src_port_wire,
            ) && port_matches(
                filter.dst_port,
                filter.dst_port_high,
                transport.dst_port_wire,
            )
        }
        FILTER_PROTO_ICMP => {
            let want_type = (filter.src_port & 0xFF) as u8;
            let want_code = (filter.dst_port & 0xFF) as u8;
            if (want_type != FILTER_ICMP_TYPE_ANY || want_code != FILTER_ICMP_CODE_ANY)
                && !transport.has_icmp
            {
                return false;
            }
            (want_type == FILTER_ICMP_TYPE_ANY || want_type == transport.icmp_type)
                && (want_code == FILTER_ICMP_CODE_ANY || want_code == transport.icmp_code)
        }
        _ => true,
    }
}

unsafe fn emit_log_frame(
    iface: &mut PfInterface,
    log_slot: &mut Option<PfLog>,
    frame_type: u32,
    rule: u32,
    pkt: &[u8],
    ihl: usize,
) -> Option<Arc<crate::handles::Event>> {
    if !iface.use_log {
        return None;
    }
    let Some(log) = log_slot.as_mut() else {
        return None;
    };
    if iface.log_id != Some(log.id) {
        return None;
    }
    let Some(buf) = log.buffer.as_mut() else {
        return None;
    };

    let additional = pkt.len().saturating_sub(ihl).min(MAX_LOG_PAYLOAD_CAPTURE);
    let captured = ihl + additional;
    let record_size = align_up(
        (PFLOGFRAME_HEADER_SIZE + captured).max(PFLOGFRAME_MIN_SIZE),
        8,
    );

    let fits_bytes = (buf.size_used as usize)
        .checked_add(record_size)
        .map_or(false, |end| end <= buf.size as usize);
    let fits_entries = buf.max_entries == 0 || buf.logged_entries < buf.max_entries;
    let offset = buf.ptr - buf.owner.base() + buf.size_used as usize;
    let timestamp = now_filetime();
    let written = fits_bytes
        && fits_entries
        && buf
            .owner
            .with_writable(offset, record_size, || {
                let dst = (buf.owner.base() + offset) as *mut u8;
                std::ptr::write_bytes(dst, 0, record_size);
                dst.cast::<i64>().write_unaligned(timestamp);
                dst.add(0x08).cast::<u32>().write_unaligned(frame_type);
                dst.add(0x0C)
                    .cast::<u32>()
                    .write_unaligned(record_size as u32);
                dst.add(0x10).cast::<u32>().write_unaligned(rule);
                dst.add(0x14)
                    .cast::<u16>()
                    .write_unaligned(additional as u16);
                dst.add(0x16).cast::<u16>().write_unaligned(ihl as u16);
                dst.add(0x18).cast::<u32>().write_unaligned(iface.name);
                dst.add(0x1C)
                    .cast::<u32>()
                    .write_unaligned(iface.binding.map_or(0, |b| b.if_index));
                std::ptr::copy_nonoverlapping(
                    pkt.as_ptr(),
                    dst.add(PFLOGFRAME_HEADER_SIZE),
                    captured,
                );
            })
            .is_some();
    if !written {
        buf.lost_entries = buf.lost_entries.saturating_add(1);
        iface.lost_log_entries = iface.lost_log_entries.saturating_add(1);
        return log.event.clone();
    }

    buf.size_used += record_size as u32;
    buf.logged_entries += 1;
    iface.total_logged = iface.total_logged.saturating_add(1);

    let reached_threshold = buf.size_used >= buf.threshold
        || (buf.max_entries != 0 && buf.logged_entries >= buf.max_entries);
    if reached_threshold {
        log.event.clone()
    } else {
        None
    }
}

struct ParsedIpv4<'a> {
    ihl: usize,
    total_len: usize,
    ip_id: u16,
    mf: bool,
    frag_offset: u16,
    proto: u8,
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    payload: &'a [u8],
}

fn parse_ipv4(pkt: &[u8]) -> Result<ParsedIpv4<'_>, u32> {
    if pkt.len() < 20 {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let version = pkt[0] >> 4;
    let ihl = ((pkt[0] & 0x0F) as usize) * 4;
    if version != 4 || ihl < 20 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if pkt.len() < ihl {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let total_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
    if total_len < ihl {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if pkt.len() < total_len {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let ip_id = u16::from_be_bytes([pkt[4], pkt[5]]);
    let frag_word = u16::from_be_bytes([pkt[6], pkt[7]]);
    let mf = (frag_word & 0x2000) != 0;
    let frag_offset = frag_word & 0x1FFF;
    let proto = pkt[9];
    let src_ip = [pkt[12], pkt[13], pkt[14], pkt[15]];
    let dst_ip = [pkt[16], pkt[17], pkt[18], pkt[19]];
    let payload = &pkt[ihl..total_len];
    Ok(ParsedIpv4 {
        ihl,
        total_len,
        ip_id,
        mf,
        frag_offset,
        proto,
        src_ip,
        dst_ip,
        payload,
    })
}

fn cache_fragment_transport(
    iface: &mut PfInterface,
    key: FragCacheKey,
    transport: CachedTransport,
) {
    if let Some(existing) = iface.frag_cache.iter_mut().find(|e| e.key == key) {
        existing.transport = transport;
        return;
    }
    if iface.frag_cache.len() >= MAX_FRAG_CACHE_ENTRIES {
        iface.frag_cache.remove(0);
    }
    iface.frag_cache.push(FragCacheEntry { key, transport });
}

unsafe fn evaluate_direction(
    iface: &mut PfInterface,
    log_slot: &mut Option<PfLog>,
    inbound: bool,
    pkt: &[u8],
    ip: &ParsedIpv4<'_>,
) -> (u32, Option<Arc<crate::handles::Event>>) {
    let is_fragment = ip.mf || ip.frag_offset != 0;
    if iface.gf_fragments > 0 && is_fragment {
        iface.frag_drops = iface.frag_drops.saturating_add(1);
        if inbound {
            iface.in_drops = iface.in_drops.saturating_add(1);
        } else {
            iface.out_drops = iface.out_drops.saturating_add(1);
        }
        let ev = emit_log_frame(iface, log_slot, PFFT_FRAG, 0, &pkt[..ip.total_len], ip.ihl);
        return (PF_ACTION_DROP, ev);
    }

    if inbound && iface.gf_stronghost > 0 {
        if let Some(binding) = iface.binding {
            if binding.ip != [0; 4] && ip.dst_ip != binding.ip {
                iface.spoof_drops = iface.spoof_drops.saturating_add(1);
                iface.in_drops = iface.in_drops.saturating_add(1);
                let ev =
                    emit_log_frame(iface, log_slot, PFFT_SPOOF, 0, &pkt[..ip.total_len], ip.ihl);
                return (PF_ACTION_DROP, ev);
            }
        }
    }

    let frag_key = FragCacheKey {
        src_ip: ip.src_ip,
        dst_ip: ip.dst_ip,
        ip_id: ip.ip_id,
        protocol: ip.proto,
    };
    let transport = if ip.frag_offset == 0 {
        let parsed = extract_transport(ip.proto, ip.payload);
        if ip.mf && iface.gf_fragcache > 0 {
            cache_fragment_transport(iface, frag_key, parsed);
        }
        parsed
    } else if iface.gf_fragcache > 0 {
        iface
            .frag_cache
            .iter()
            .find(|e| e.key == frag_key)
            .map(|e| e.transport)
            .unwrap_or(CachedTransport {
                src_port_wire: 0,
                dst_port_wire: 0,
                tcp_established: false,
                tcp_pure_syn: false,
                icmp_type: 0,
                icmp_code: 0,
                has_ports: false,
                has_icmp: false,
            })
    } else {
        CachedTransport {
            src_port_wire: 0,
            dst_port_wire: 0,
            tcp_established: false,
            tcp_pure_syn: false,
            icmp_type: 0,
            icmp_code: 0,
            has_ports: false,
            has_icmp: false,
        }
    };

    let (default_action, filters) = if inbound {
        (iface.in_action, &mut iface.in_filters)
    } else {
        (iface.out_action, &mut iface.out_filters)
    };

    let mut matched_rule = None;
    for filter in filters.iter_mut() {
        if filter_matches_packet(filter, ip.src_ip, ip.dst_ip, ip.proto, &transport) {
            filter.packets_filtered = filter.packets_filtered.saturating_add(1);
            matched_rule = Some(filter.rule);
            break;
        }
    }

    let action = match matched_rule {
        Some(_) => {
            if default_action == PF_ACTION_FORWARD {
                PF_ACTION_DROP
            } else {
                PF_ACTION_FORWARD
            }
        }
        None => default_action,
    };

    if action == PF_ACTION_DROP {
        if inbound {
            iface.in_drops = iface.in_drops.saturating_add(1);
        } else {
            iface.out_drops = iface.out_drops.saturating_add(1);
        }
        if transport.tcp_pure_syn {
            iface.syn_drops = iface.syn_drops.saturating_add(1);
        }
        let rule = matched_rule.unwrap_or(0);
        let ev = emit_log_frame(
            iface,
            log_slot,
            PFFT_FILTER,
            rule,
            &pkt[..ip.total_len],
            ip.ihl,
        );
        return (PF_ACTION_DROP, ev);
    }

    (PF_ACTION_FORWARD, None)
}

pub(super) unsafe extern "win64" fn PfAddFiltersToInterface(
    ih: usize,
    c_in_filters: u32,
    pfilt_in: *const u8,
    c_out_filters: u32,
    pfilt_out: *const u8,
    pf_handle: *mut usize,
) -> u32 {
    if ih == 0 || ih == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if c_in_filters == 0 && c_out_filters == 0 {
        return with_engine(|engine| {
            if engine.interfaces.contains_key(&ih) {
                PFERROR_NO_FILTERS_GIVEN
            } else {
                PFERROR_NO_PF_INTERFACE
            }
        });
    }
    let Some(total) = c_in_filters.checked_add(c_out_filters) else {
        return ERROR_INVALID_PARAMETER;
    };
    if total > MAX_FILTERS_PER_CALL {
        return ERROR_INVALID_PARAMETER;
    }
    if !pf_handle.is_null() && writable(pf_handle, total as usize).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let in_parsed = match read_filter_descriptors(pfilt_in, c_in_filters) {
        Ok(list) => list,
        Err(code) => return code,
    };
    let out_parsed = match read_filter_descriptors(pfilt_out, c_out_filters) {
        Ok(list) => list,
        Err(code) => return code,
    };

    let result = with_engine(|engine| {
        let Some(iface) = engine.interfaces.get(&ih) else {
            return Err(PFERROR_NO_PF_INTERFACE);
        };
        let current = iface.in_filters.len() + iface.out_filters.len();
        if current.saturating_add(total as usize) > MAX_FILTERS_PER_IFACE {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }

        let mut handles = Vec::with_capacity(total as usize);
        for _ in 0..total {
            let Some(h) = engine.alloc_filter_handle() else {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            };
            handles.push(h);
        }

        let iface = engine.interfaces.get_mut(&ih).unwrap();
        let mut cursor = 0usize;
        for f in in_parsed {
            iface.in_filters.push(f.into_live(handles[cursor]));
            cursor += 1;
        }
        for f in out_parsed {
            iface.out_filters.push(f.into_live(handles[cursor]));
            cursor += 1;
        }
        Ok(handles)
    });

    match result {
        Ok(handles) => {
            if !pf_handle.is_null() {
                for (i, h) in handles.into_iter().enumerate() {
                    pf_handle.add(i).write_unaligned(h);
                }
            }
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

pub(super) unsafe extern "win64" fn PfRemoveFiltersFromInterface(
    ih: usize,
    c_in_filters: u32,
    pfilt_in: *const u8,
    c_out_filters: u32,
    pfilt_out: *const u8,
) -> u32 {
    if ih == 0 || ih == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if c_in_filters == 0 && c_out_filters == 0 {
        return with_engine(|engine| {
            if engine.interfaces.contains_key(&ih) {
                PFERROR_NO_FILTERS_GIVEN
            } else {
                PFERROR_NO_PF_INTERFACE
            }
        });
    }
    if c_in_filters
        .checked_add(c_out_filters)
        .map_or(true, |t| t > MAX_FILTERS_PER_CALL)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let in_parsed = match read_filter_descriptors(pfilt_in, c_in_filters) {
        Ok(list) => list,
        Err(code) => return code,
    };
    let out_parsed = match read_filter_descriptors(pfilt_out, c_out_filters) {
        Ok(list) => list,
        Err(code) => return code,
    };

    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&ih) else {
            return PFERROR_NO_PF_INTERFACE;
        };

        let mut in_indices = Vec::with_capacity(in_parsed.len());
        for wanted in &in_parsed {
            let found =
                iface
                    .in_filters
                    .iter()
                    .enumerate()
                    .find(|(idx, f)| !in_indices.contains(idx) && wanted.matches_live(f, true))
                    .or_else(|| {
                        iface.in_filters.iter().enumerate().find(|(idx, f)| {
                            !in_indices.contains(idx) && wanted.matches_live(f, false)
                        })
                    })
                    .map(|(idx, _)| idx);
            let Some(idx) = found else {
                return err::ERROR_NOT_FOUND;
            };
            in_indices.push(idx);
        }

        let mut out_indices = Vec::with_capacity(out_parsed.len());
        for wanted in &out_parsed {
            let found = iface
                .out_filters
                .iter()
                .enumerate()
                .find(|(idx, f)| !out_indices.contains(idx) && wanted.matches_live(f, true))
                .or_else(|| {
                    iface.out_filters.iter().enumerate().find(|(idx, f)| {
                        !out_indices.contains(idx) && wanted.matches_live(f, false)
                    })
                })
                .map(|(idx, _)| idx);
            let Some(idx) = found else {
                return err::ERROR_NOT_FOUND;
            };
            out_indices.push(idx);
        }

        in_indices.sort_unstable_by(|a, b| b.cmp(a));
        for idx in in_indices {
            iface.in_filters.remove(idx);
        }
        out_indices.sort_unstable_by(|a, b| b.cmp(a));
        for idx in out_indices {
            iface.out_filters.remove(idx);
        }
        ERROR_SUCCESS
    })
}

pub(super) unsafe extern "win64" fn PfRemoveFilterHandles(
    p_interface: usize,
    c_filters: u32,
    pv_handles: *const usize,
) -> u32 {
    if p_interface == 0 || p_interface == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if c_filters == 0 {
        return with_engine(|engine| {
            if engine.interfaces.contains_key(&p_interface) {
                PFERROR_NO_FILTERS_GIVEN
            } else {
                PFERROR_NO_PF_INTERFACE
            }
        });
    }
    if c_filters > MAX_FILTERS_PER_CALL || readable(pv_handles, c_filters).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut handles = Vec::with_capacity(c_filters as usize);
    for i in 0..c_filters as usize {
        handles.push(pv_handles.add(i).read_unaligned());
    }

    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&p_interface) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        let mut remove_in = Vec::new();
        let mut remove_out = Vec::new();
        for h in handles {
            if h == 0 {
                return err::ERROR_INVALID_HANDLE;
            }
            if let Some(idx) = iface.in_filters.iter().position(|f| f.handle == h) {
                if remove_in.contains(&idx) {
                    return err::ERROR_INVALID_HANDLE;
                }
                remove_in.push(idx);
            } else if let Some(idx) = iface.out_filters.iter().position(|f| f.handle == h) {
                if remove_out.contains(&idx) {
                    return err::ERROR_INVALID_HANDLE;
                }
                remove_out.push(idx);
            } else {
                return err::ERROR_INVALID_HANDLE;
            }
        }
        remove_in.sort_unstable_by(|a, b| b.cmp(a));
        for idx in remove_in {
            iface.in_filters.remove(idx);
        }
        remove_out.sort_unstable_by(|a, b| b.cmp(a));
        for idx in remove_out {
            iface.out_filters.remove(idx);
        }
        ERROR_SUCCESS
    })
}

pub(super) extern "win64" fn PfAddGlobalFilterToInterface(
    p_interface: usize,
    gf_filter: u32,
) -> u32 {
    if p_interface == 0 || p_interface == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if !matches!(gf_filter, GF_FRAGMENTS | GF_STRONGHOST | GF_FRAGCACHE) {
        return ERROR_INVALID_PARAMETER;
    }
    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&p_interface) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        match gf_filter {
            GF_FRAGMENTS => iface.gf_fragments = iface.gf_fragments.saturating_add(1),
            GF_STRONGHOST => iface.gf_stronghost = iface.gf_stronghost.saturating_add(1),
            GF_FRAGCACHE => iface.gf_fragcache = iface.gf_fragcache.saturating_add(1),
            _ => unreachable!(),
        }
        ERROR_SUCCESS
    })
}

pub(super) extern "win64" fn PfRemoveGlobalFilterFromInterface(
    p_interface: usize,
    gf_filter: u32,
) -> u32 {
    if p_interface == 0 || p_interface == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if !matches!(gf_filter, GF_FRAGMENTS | GF_STRONGHOST | GF_FRAGCACHE) {
        return ERROR_INVALID_PARAMETER;
    }
    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&p_interface) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        let slot = match gf_filter {
            GF_FRAGMENTS => &mut iface.gf_fragments,
            GF_STRONGHOST => &mut iface.gf_stronghost,
            GF_FRAGCACHE => &mut iface.gf_fragcache,
            _ => unreachable!(),
        };
        if *slot == 0 {
            return err::ERROR_NOT_FOUND;
        }
        *slot -= 1;
        if gf_filter == GF_FRAGCACHE && *slot == 0 {
            iface.frag_cache.clear();
        }
        ERROR_SUCCESS
    })
}

pub(super) unsafe extern "win64" fn PfRebindFilters(
    p_interface: usize,
    p_late_bind_info: *const u8,
) -> u32 {
    if p_interface == 0 || p_interface == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if readable(p_late_bind_info, PF_LATEBIND_INFO_SIZE as u32).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let src_ptr = p_late_bind_info.add(0x00).cast::<usize>().read_unaligned() as *const [u8; 4];
    let dst_ptr = p_late_bind_info.add(0x08).cast::<usize>().read_unaligned() as *const [u8; 4];
    let mask_ptr = p_late_bind_info.add(0x10).cast::<usize>().read_unaligned() as *const [u8; 4];

    let Ok(new_src) = read(src_ptr) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(new_dst) = read(dst_ptr) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(new_mask) = read(mask_ptr) else {
        return ERROR_INVALID_PARAMETER;
    };

    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&p_interface) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        for filter in iface
            .in_filters
            .iter_mut()
            .chain(iface.out_filters.iter_mut())
        {
            let lb = filter.late_bound;
            if lb & LB_SRC_ADDR_USE_SRCADDR_FLAG != 0 {
                filter.src_addr = new_src;
            } else if lb & LB_SRC_ADDR_USE_DSTADDR_FLAG != 0 {
                filter.src_addr = new_dst;
            }
            if lb & LB_DST_ADDR_USE_SRCADDR_FLAG != 0 {
                filter.dst_addr = new_src;
            } else if lb & LB_DST_ADDR_USE_DSTADDR_FLAG != 0 {
                filter.dst_addr = new_dst;
            }
            if lb & LB_SRC_MASK_LATE_FLAG != 0 {
                filter.src_mask = new_mask;
            }
            if lb & LB_DST_MASK_LATE_FLAG != 0 {
                filter.dst_mask = new_mask;
            }
        }
        ERROR_SUCCESS
    })
}

pub(super) extern "win64" fn PfMakeLog(h_event: HANDLE) -> u32 {
    let event = if h_event.is_null() {
        None
    } else {
        let Some(ev) = crate::handles::get_as::<crate::handles::Event>(h_event) else {
            return err::ERROR_INVALID_HANDLE;
        };
        if let Err(code) = crate::handles::event_access(h_event, crate::handles::EVENT_MODIFY_STATE)
        {
            return code;
        }
        Some(ev)
    };
    with_engine(|engine| {
        if engine.log.is_some() {
            return ERROR_ALREADY_ASSIGNED;
        }
        let id = engine.alloc_log_id();
        engine.log = Some(PfLog {
            id,
            event,
            buffer: None,
        });
        ERROR_SUCCESS
    })
}

pub(super) unsafe extern "win64" fn PfSetLogBuffer(
    pb_buffer: *mut u8,
    dw_size: u32,
    dw_threshold: u32,
    dw_entries: u32,
    pdw_logged_entries: *mut u32,
    pdw_lost_entries: *mut u32,
    pdw_size_used: *mut u32,
) -> u32 {
    if (dw_size as usize) < PFLOGFRAME_MIN_SIZE {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if ((pb_buffer as usize) & 7) != 0 || (dw_size & 7) != 0 {
        return ERROR_MAPPED_ALIGNMENT;
    }
    if dw_threshold > dw_size || (dw_threshold as usize) < PFLOGFRAME_MIN_SIZE {
        return ERROR_INVALID_PARAMETER;
    }
    if (dw_entries as u64)
        .checked_mul(PFLOGFRAME_MIN_SIZE as u64)
        .map_or(true, |min_bytes| min_bytes > dw_size as u64)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if writable(pdw_logged_entries, 1).is_err()
        || writable(pdw_lost_entries, 1).is_err()
        || writable(pdw_size_used, 1).is_err()
        || writable(pb_buffer, dw_size as usize).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }

    // These counters describe the previous buffer. Publishing them into the
    // new buffer could race the first log entry after the engine lock drops.
    let start = pb_buffer as usize;
    let end = start.saturating_add(dw_size as usize);
    let counters = [
        pdw_logged_entries as usize,
        pdw_lost_entries as usize,
        pdw_size_used as usize,
    ];
    for (i, &addr) in counters.iter().enumerate() {
        if (addr < end && start < addr.saturating_add(4))
            || counters[..i].iter().any(|&prev| addr.abs_diff(prev) < 4)
        {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let result = with_engine(|engine| {
        let Some(log) = engine.log.as_mut() else {
            return Err(err::ERROR_INVALID_HANDLE);
        };
        let owner =
            crate::kernel32::memory::borrow_heap_range(pb_buffer as usize, dw_size as usize)
                .ok_or(ERROR_INVALID_PARAMETER)?;
        let prev = log
            .buffer
            .replace(PfLogBuffer {
                owner,
                ptr: pb_buffer as usize,
                size: dw_size,
                threshold: dw_threshold,
                max_entries: dw_entries,
                logged_entries: 0,
                lost_entries: 0,
                size_used: 0,
            })
            .map(|b| (b.logged_entries, b.lost_entries, b.size_used))
            .unwrap_or((0, 0, 0));
        pdw_logged_entries.write_unaligned(prev.0);
        pdw_lost_entries.write_unaligned(prev.1);
        pdw_size_used.write_unaligned(prev.2);
        Ok(())
    });

    match result {
        Ok(()) => ERROR_SUCCESS,
        Err(code) => code,
    }
}

pub(super) extern "win64" fn PfDeleteLog() -> u32 {
    with_engine(|engine| {
        if engine.log.take().is_some() {
            ERROR_SUCCESS
        } else {
            err::ERROR_INVALID_HANDLE
        }
    })
}

pub(super) unsafe extern "win64" fn PfGetInterfaceStatistics(
    p_interface: usize,
    ppf_stats: *mut u8,
    pdw_buffer_size: *mut u32,
    f_reset_counters: BOOL,
) -> u32 {
    if p_interface == 0 || p_interface == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if writable(pdw_buffer_size, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let caller_size = pdw_buffer_size.read_unaligned() as usize;

    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&p_interface) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        let total_filters = iface.in_filters.len() + iface.out_filters.len();
        let Some(needed) = total_filters
            .checked_mul(PF_PER_FILTER_STATS_BYTES)
            .and_then(|n| n.checked_add(PF_INTERFACE_STATS_HEADER_SIZE))
            .filter(|&n| n <= u32::MAX as usize)
        else {
            return err::ERROR_NOT_ENOUGH_MEMORY;
        };

        if caller_size < PF_INTERFACE_STATS_HEADER_SIZE {
            pdw_buffer_size.write_unaligned(needed as u32);
            return PFERROR_BUFFER_TOO_SMALL;
        }

        let write_len = if caller_size < needed {
            PF_INTERFACE_STATS_HEADER_SIZE
        } else {
            needed
        };
        if writable(ppf_stats, write_len).is_err() {
            return ERROR_INVALID_PARAMETER;
        }

        let mut dw_flags = 0u32;
        if iface.binding.is_some() {
            dw_flags |= PF_STATS_FLAG_BOUND;
        }
        if iface.gf_fragments > 0 {
            dw_flags |= PF_STATS_FLAG_FRAGMENTS;
        }
        if iface.gf_stronghost > 0 {
            dw_flags |= PF_STATS_FLAG_STRONGHOST;
        }
        if iface.gf_fragcache > 0 {
            dw_flags |= PF_STATS_FLAG_FRAGCACHE;
        }
        if iface.use_log {
            dw_flags |= PF_STATS_FLAG_LOG_ENABLED;
        }

        std::ptr::write_bytes(ppf_stats, 0, write_len);
        ppf_stats
            .add(0x00)
            .cast::<usize>()
            .write_unaligned(iface.handle);
        ppf_stats.add(0x08).cast::<u32>().write_unaligned(dw_flags);
        ppf_stats
            .add(0x0C)
            .cast::<u32>()
            .write_unaligned(iface.in_drops);
        ppf_stats
            .add(0x10)
            .cast::<u32>()
            .write_unaligned(iface.out_drops);
        ppf_stats
            .add(0x14)
            .cast::<u32>()
            .write_unaligned(iface.in_action);
        ppf_stats
            .add(0x18)
            .cast::<u32>()
            .write_unaligned(iface.out_action);
        ppf_stats
            .add(0x1C)
            .cast::<u32>()
            .write_unaligned(iface.in_filters.len() as u32);
        ppf_stats
            .add(0x20)
            .cast::<u32>()
            .write_unaligned(iface.out_filters.len() as u32);
        ppf_stats
            .add(0x24)
            .cast::<u32>()
            .write_unaligned(iface.frag_drops);
        ppf_stats
            .add(0x28)
            .cast::<u32>()
            .write_unaligned(iface.spoof_drops);
        ppf_stats.add(0x2C).cast::<u32>().write_unaligned(0);
        ppf_stats.add(0x30).cast::<u32>().write_unaligned(0);
        ppf_stats
            .add(0x38)
            .cast::<i64>()
            .write_unaligned(iface.syn_drops);
        ppf_stats
            .add(0x40)
            .cast::<i64>()
            .write_unaligned(iface.total_logged);
        ppf_stats
            .add(0x48)
            .cast::<u32>()
            .write_unaligned(iface.lost_log_entries);

        if caller_size < needed {
            pdw_buffer_size.write_unaligned(needed as u32);
            return ERROR_INSUFFICIENT_BUFFER;
        }

        let addr_region_off = PF_INTERFACE_STATS_HEADER_SIZE + total_filters * PF_FILTER_STATS_SIZE;
        for (i, f) in iface
            .in_filters
            .iter()
            .chain(iface.out_filters.iter())
            .enumerate()
        {
            let entry = ppf_stats.add(PF_INTERFACE_STATS_HEADER_SIZE + i * PF_FILTER_STATS_SIZE);
            let abuf = ppf_stats.add(addr_region_off + i * PF_FILTER_ADDR_BLOCK_SIZE);

            abuf.add(0).cast::<[u8; 4]>().write_unaligned(f.src_addr);
            abuf.add(4).cast::<[u8; 4]>().write_unaligned(f.src_mask);
            abuf.add(8).cast::<[u8; 4]>().write_unaligned(f.dst_addr);
            abuf.add(12).cast::<[u8; 4]>().write_unaligned(f.dst_mask);

            entry
                .add(0x00)
                .cast::<u32>()
                .write_unaligned(f.packets_filtered);
            entry.add(0x08).cast::<u32>().write_unaligned(f.flags);
            entry.add(0x0C).cast::<u32>().write_unaligned(f.rule);
            entry.add(0x10).cast::<u32>().write_unaligned(PF_IPV4);
            entry
                .add(0x18)
                .cast::<usize>()
                .write_unaligned(abuf as usize);
            entry
                .add(0x20)
                .cast::<usize>()
                .write_unaligned((abuf as usize) + 4);
            entry
                .add(0x28)
                .cast::<usize>()
                .write_unaligned((abuf as usize) + 8);
            entry
                .add(0x30)
                .cast::<usize>()
                .write_unaligned((abuf as usize) + 12);
            entry.add(0x38).cast::<u32>().write_unaligned(f.protocol);
            entry.add(0x3C).cast::<u32>().write_unaligned(f.late_bound);
            entry.add(0x40).cast::<u16>().write_unaligned(f.src_port);
            entry.add(0x42).cast::<u16>().write_unaligned(f.dst_port);
            entry
                .add(0x44)
                .cast::<u16>()
                .write_unaligned(f.src_port_high);
            entry
                .add(0x46)
                .cast::<u16>()
                .write_unaligned(f.dst_port_high);
        }

        pdw_buffer_size.write_unaligned(needed as u32);

        if f_reset_counters != FALSE {
            iface.in_drops = 0;
            iface.out_drops = 0;
            iface.frag_drops = 0;
            iface.spoof_drops = 0;
            iface.syn_drops = 0;
            iface.total_logged = 0;
            iface.lost_log_entries = 0;
            for f in iface
                .in_filters
                .iter_mut()
                .chain(iface.out_filters.iter_mut())
            {
                f.packets_filtered = 0;
            }
        }
        ERROR_SUCCESS
    })
}

pub(super) unsafe extern "win64" fn PfTestPacket(
    p_in_interface: usize,
    p_out_interface: usize,
    c_bytes: u32,
    pb_packet: *const u8,
    pp_action: *mut u32,
) -> u32 {
    if writable(pp_action, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if p_in_interface == 0 && p_out_interface == 0 {
        pp_action.write_unaligned(PF_ACTION_FORWARD);
        return ERROR_SUCCESS;
    }
    if p_in_interface == usize::MAX || p_out_interface == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    if p_in_interface != 0 && p_in_interface == p_out_interface {
        return with_engine(|engine| {
            if engine.interfaces.contains_key(&p_in_interface) {
                ERROR_INVALID_PARAMETER
            } else {
                PFERROR_NO_PF_INTERFACE
            }
        });
    }
    if c_bytes > MAX_PACKET_BYTES {
        return ERROR_INVALID_PARAMETER;
    }
    if c_bytes < 20 {
        return with_engine(|engine| {
            if (p_in_interface != 0 && !engine.interfaces.contains_key(&p_in_interface))
                || (p_out_interface != 0 && !engine.interfaces.contains_key(&p_out_interface))
            {
                PFERROR_NO_PF_INTERFACE
            } else {
                ERROR_INSUFFICIENT_BUFFER
            }
        });
    }
    if readable(pb_packet, c_bytes).is_err() {
        return ERROR_INVALID_PARAMETER;
    }

    let mut pkt = vec![0u8; c_bytes as usize];
    std::ptr::copy_nonoverlapping(pb_packet, pkt.as_mut_ptr(), c_bytes as usize);
    let ip = match parse_ipv4(&pkt) {
        Ok(parsed) => parsed,
        Err(code) => {
            return with_engine(|engine| {
                if (p_in_interface != 0 && !engine.interfaces.contains_key(&p_in_interface))
                    || (p_out_interface != 0 && !engine.interfaces.contains_key(&p_out_interface))
                {
                    PFERROR_NO_PF_INTERFACE
                } else {
                    code
                }
            });
        }
    };

    let outcome = with_engine(|engine| {
        if (p_in_interface != 0 && !engine.interfaces.contains_key(&p_in_interface))
            || (p_out_interface != 0 && !engine.interfaces.contains_key(&p_out_interface))
        {
            return Err(PFERROR_NO_PF_INTERFACE);
        }

        if p_in_interface != 0 {
            let iface = engine.interfaces.get_mut(&p_in_interface).unwrap();
            let (action, ev) = evaluate_direction(iface, &mut engine.log, true, &pkt, &ip);
            if action == PF_ACTION_DROP {
                return Ok((PF_ACTION_DROP, ev));
            }
        }

        if p_out_interface != 0 {
            let iface = engine.interfaces.get_mut(&p_out_interface).unwrap();
            let (action, ev) = evaluate_direction(iface, &mut engine.log, false, &pkt, &ip);
            if action == PF_ACTION_DROP {
                return Ok((PF_ACTION_DROP, ev));
            }
        }

        Ok((PF_ACTION_FORWARD, None))
    });

    match outcome {
        Ok((action, signal_event)) => {
            pp_action.write_unaligned(action);
            if let Some(ev) = signal_event {
                ev.set();
            }
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::iphlpapi::pf::{
        PfBindInterfaceToIPAddress, PfCreateInterface, PfDeleteInterface, PfUnBindInterface,
    };
    use crate::types::TRUE;

    fn make_ipv4_tcp(
        src: [u8; 4],
        dst: [u8; 4],
        sport: u16,
        dport: u16,
        tcp_flags: u8,
        ip_id: u16,
        frag_word: u16,
    ) -> Vec<u8> {
        let total_len: u16 = 40;
        let mut pkt = vec![0u8; total_len as usize];
        pkt[0] = 0x45;
        pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
        pkt[4..6].copy_from_slice(&ip_id.to_be_bytes());
        pkt[6..8].copy_from_slice(&frag_word.to_be_bytes());
        pkt[8] = 64;
        pkt[9] = FILTER_PROTO_TCP as u8;
        pkt[12..16].copy_from_slice(&src);
        pkt[16..20].copy_from_slice(&dst);
        pkt[20..22].copy_from_slice(&sport.to_be_bytes());
        pkt[22..24].copy_from_slice(&dport.to_be_bytes());
        pkt[32] = 0x50;
        pkt[33] = tcp_flags;
        pkt
    }

    fn make_ipv4_icmp(src: [u8; 4], dst: [u8; 4], icmp_type: u8, icmp_code: u8) -> Vec<u8> {
        let total_len: u16 = 28;
        let mut pkt = vec![0u8; total_len as usize];
        pkt[0] = 0x45;
        pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
        pkt[8] = 64;
        pkt[9] = FILTER_PROTO_ICMP as u8;
        pkt[12..16].copy_from_slice(&src);
        pkt[16..20].copy_from_slice(&dst);
        pkt[20] = icmp_type;
        pkt[21] = icmp_code;
        pkt
    }

    fn encode_descriptor(
        flags: u32,
        rule: u32,
        pfat_type: u32,
        src_addr: *const [u8; 4],
        src_mask: *const [u8; 4],
        dst_addr: *const [u8; 4],
        dst_mask: *const [u8; 4],
        protocol: u32,
        late_bound: u32,
        src_port: u16,
        dst_port: u16,
        src_port_high: u16,
        dst_port_high: u16,
    ) -> [u8; PF_FILTER_DESCRIPTOR_SIZE] {
        let mut raw = [0u8; PF_FILTER_DESCRIPTOR_SIZE];
        raw[0x00..0x04].copy_from_slice(&flags.to_le_bytes());
        raw[0x04..0x08].copy_from_slice(&rule.to_le_bytes());
        raw[0x08..0x0C].copy_from_slice(&pfat_type.to_le_bytes());
        raw[0x10..0x18].copy_from_slice(&(src_addr as usize).to_le_bytes());
        raw[0x18..0x20].copy_from_slice(&(src_mask as usize).to_le_bytes());
        raw[0x20..0x28].copy_from_slice(&(dst_addr as usize).to_le_bytes());
        raw[0x28..0x30].copy_from_slice(&(dst_mask as usize).to_le_bytes());
        raw[0x30..0x34].copy_from_slice(&protocol.to_le_bytes());
        raw[0x34..0x38].copy_from_slice(&late_bound.to_le_bytes());
        raw[0x38..0x3A].copy_from_slice(&src_port.to_le_bytes());
        raw[0x3A..0x3C].copy_from_slice(&dst_port.to_le_bytes());
        raw[0x3C..0x3E].copy_from_slice(&src_port_high.to_le_bytes());
        raw[0x3E..0x40].copy_from_slice(&dst_port_high.to_le_bytes());
        raw
    }

    #[test]
    fn filters_rebind_global_stats_and_packet_eval() {
        unsafe {
            let mut h_in = 0usize;
            let mut h_out = 0usize;
            assert_eq!(
                PfCreateInterface(
                    0x2071,
                    PF_ACTION_FORWARD,
                    PF_ACTION_FORWARD,
                    FALSE,
                    TRUE,
                    &mut h_in
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                PfCreateInterface(
                    0x2072,
                    PF_ACTION_DROP,
                    PF_ACTION_FORWARD,
                    FALSE,
                    TRUE,
                    &mut h_out
                ),
                ERROR_SUCCESS
            );

            let zero = [0u8; 4];
            let full = [255u8; 4];
            let src_ip = [10, 0, 0, 1u8];
            let dst_ip = [10, 0, 0, 2u8];

            // Inbound filter: drop TCP dst port range 8000..=8010 with FD_FLAGS_NOSYN, rule 42.
            let desc_in = encode_descriptor(
                FD_FLAGS_NOSYN,
                42,
                PF_IPV4,
                &zero,
                &zero,
                &dst_ip,
                &full,
                FILTER_PROTO_TCP,
                LB_DST_ADDR_USE_DSTADDR_FLAG | LB_DST_MASK_LATE_FLAG,
                0,
                8000,
                0,
                8010,
            );
            // Outbound filter: drop ICMP echo request (type 8, code 0), rule 99.
            let desc_out = encode_descriptor(
                0,
                99,
                PF_IPV4,
                &zero,
                &zero,
                &zero,
                &zero,
                FILTER_PROTO_ICMP,
                0,
                8,
                0,
                0,
                0,
            );

            // Odd-aligned filter input & handle output buffers.
            let mut in_raw = vec![0xAAu8; PF_FILTER_DESCRIPTOR_SIZE + 2];
            in_raw[1..1 + PF_FILTER_DESCRIPTOR_SIZE].copy_from_slice(&desc_in);
            let mut out_raw = vec![0xBBu8; PF_FILTER_DESCRIPTOR_SIZE + 2];
            out_raw[1..1 + PF_FILTER_DESCRIPTOR_SIZE].copy_from_slice(&desc_out);
            let mut handles_raw = [0xCCu8; 18];
            let handles_ptr = handles_raw.as_mut_ptr().add(1).cast::<usize>();

            assert_eq!(
                PfAddFiltersToInterface(
                    h_in,
                    1,
                    in_raw.as_ptr().add(1),
                    1,
                    out_raw.as_ptr().add(1),
                    handles_ptr
                ),
                ERROR_SUCCESS
            );
            assert_eq!(handles_raw[0], 0xCC);
            assert_eq!(handles_raw[17], 0xCC);
            let fh_in = handles_ptr.read_unaligned();
            let fh_out = handles_ptr.add(1).read_unaligned();
            assert_ne!(fh_in, 0);
            assert_ne!(fh_out, 0);
            assert_ne!(fh_in, fh_out);

            // Cross-interface handle removal must fail without touching h_in.
            assert_eq!(
                PfRemoveFilterHandles(h_out, 1, &fh_in),
                err::ERROR_INVALID_HANDLE
            );

            // Pure SYN packet must NOT match FD_FLAGS_NOSYN filter -> FORWARD.
            let syn_pkt = make_ipv4_tcp(src_ip, dst_ip, 50000, 8005, 0x02, 1, 0);
            let mut action = 99u32;
            assert_eq!(
                PfTestPacket(h_in, 0, syn_pkt.len() as u32, syn_pkt.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_FORWARD);

            // Established ACK packet to port 8005 matches -> DROP.
            let ack_pkt = make_ipv4_tcp(src_ip, dst_ip, 50000, 8005, 0x10, 2, 0);
            assert_eq!(
                PfTestPacket(h_in, 0, ack_pkt.len() as u32, ack_pkt.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);

            // Rebind late-bound filter on h_in to new destination 192.168.50.9/32.
            let new_src = [192, 168, 50, 1u8];
            let new_dst = [192, 168, 50, 9u8];
            let new_mask = [255, 255, 255, 255u8];
            let mut lb_raw = [0u8; PF_LATEBIND_INFO_SIZE + 2];
            lb_raw[1..9].copy_from_slice(&(&new_src as *const [u8; 4] as usize).to_le_bytes());
            lb_raw[9..17].copy_from_slice(&(&new_dst as *const [u8; 4] as usize).to_le_bytes());
            lb_raw[17..25].copy_from_slice(&(&new_mask as *const [u8; 4] as usize).to_le_bytes());
            assert_eq!(PfRebindFilters(h_in, lb_raw.as_ptr().add(1)), ERROR_SUCCESS);

            // Old dst now forwards; new dst drops.
            assert_eq!(
                PfTestPacket(h_in, 0, ack_pkt.len() as u32, ack_pkt.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_FORWARD);
            let ack_new = make_ipv4_tcp(src_ip, new_dst, 50000, 8005, 0x10, 3, 0);
            assert_eq!(
                PfTestPacket(h_in, 0, ack_new.len() as u32, ack_new.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);

            // Outbound ICMP echo request matches desc_out -> DROP.
            let icmp_pkt = make_ipv4_icmp(src_ip, dst_ip, 8, 0);
            assert_eq!(
                PfTestPacket(
                    0,
                    h_in,
                    icmp_pkt.len() as u32,
                    icmp_pkt.as_ptr(),
                    &mut action
                ),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);

            // Global filter GF_FRAGMENTS drops fragmented packets and increments dwFrag.
            assert_eq!(
                PfAddGlobalFilterToInterface(h_in, GF_FRAGMENTS),
                ERROR_SUCCESS
            );
            let frag_pkt = make_ipv4_tcp(src_ip, dst_ip, 50000, 443, 0x10, 9, 0x2000);
            assert_eq!(
                PfTestPacket(
                    h_in,
                    0,
                    frag_pkt.len() as u32,
                    frag_pkt.as_ptr(),
                    &mut action
                ),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);
            assert_eq!(
                PfRemoveGlobalFilterFromInterface(h_in, GF_FRAGMENTS),
                ERROR_SUCCESS
            );
            assert_eq!(
                PfRemoveGlobalFilterFromInterface(h_in, GF_FRAGMENTS),
                err::ERROR_NOT_FOUND
            );

            // Strong host check with local 127.0.0.1 binding.
            let lo = [127, 0, 0, 1u8];
            assert_eq!(
                PfBindInterfaceToIPAddress(h_in, PF_IPV4, lo.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                PfAddGlobalFilterToInterface(h_in, GF_STRONGHOST),
                ERROR_SUCCESS
            );
            let spoof_pkt = make_ipv4_tcp(src_ip, dst_ip, 50000, 443, 0x10, 10, 0);
            assert_eq!(
                PfTestPacket(
                    h_in,
                    0,
                    spoof_pkt.len() as u32,
                    spoof_pkt.as_ptr(),
                    &mut action
                ),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);
            let local_pkt = make_ipv4_tcp(src_ip, lo, 50000, 443, 0x10, 11, 0);
            assert_eq!(
                PfTestPacket(
                    h_in,
                    0,
                    local_pkt.len() as u32,
                    local_pkt.as_ptr(),
                    &mut action
                ),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_FORWARD);
            assert_eq!(
                PfRemoveGlobalFilterFromInterface(h_in, GF_STRONGHOST),
                ERROR_SUCCESS
            );
            assert_eq!(PfUnBindInterface(h_in), ERROR_SUCCESS);

            // Two-stage statistics probe + full read + reset counters.
            let mut sz = 0u32;
            assert_eq!(
                PfGetInterfaceStatistics(h_in, std::ptr::null_mut(), &mut sz, FALSE),
                PFERROR_BUFFER_TOO_SMALL
            );
            assert_eq!(
                sz as usize,
                PF_INTERFACE_STATS_HEADER_SIZE + 2 * PF_PER_FILTER_STATS_BYTES
            );

            let mut hdr_only = [0u8; PF_INTERFACE_STATS_HEADER_SIZE];
            let mut hdr_sz = PF_INTERFACE_STATS_HEADER_SIZE as u32;
            assert_eq!(
                PfGetInterfaceStatistics(h_in, hdr_only.as_mut_ptr(), &mut hdr_sz, FALSE),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(hdr_sz, sz);
            assert_eq!(
                hdr_only.as_ptr().add(0x0C).cast::<u32>().read_unaligned(),
                4
            ); // dwInDrops
            assert_eq!(
                hdr_only.as_ptr().add(0x10).cast::<u32>().read_unaligned(),
                1
            ); // dwOutDrops
            assert_eq!(
                hdr_only.as_ptr().add(0x24).cast::<u32>().read_unaligned(),
                1
            ); // dwFrag
            assert_eq!(
                hdr_only.as_ptr().add(0x28).cast::<u32>().read_unaligned(),
                1
            ); // dwSpoof

            let mut full_stats = vec![0u8; sz as usize + 2];
            let stats_ptr = full_stats.as_mut_ptr().add(1);
            let mut full_sz = sz;
            assert_eq!(
                PfGetInterfaceStatistics(h_in, stats_ptr, &mut full_sz, TRUE),
                ERROR_SUCCESS
            );
            // FilterInfo[0] (in-filter) has 2 hits and rebound dst_addr == 192.168.50.9.
            let f0 = stats_ptr.add(PF_INTERFACE_STATS_HEADER_SIZE);
            assert_eq!(f0.add(0x00).cast::<u32>().read_unaligned(), 2);
            assert_eq!(f0.add(0x0C).cast::<u32>().read_unaligned(), 42);
            let f0_dst_ptr = f0.add(0x28).cast::<usize>().read_unaligned() as *const [u8; 4];
            assert_eq!(f0_dst_ptr.read_unaligned(), new_dst);

            // Counters were reset by fResetCounters = TRUE.
            assert_eq!(
                PfGetInterfaceStatistics(h_in, stats_ptr, &mut full_sz, FALSE),
                ERROR_SUCCESS
            );
            assert_eq!(stats_ptr.add(0x0C).cast::<u32>().read_unaligned(), 0);
            assert_eq!(f0.add(0x00).cast::<u32>().read_unaligned(), 0);

            // Remove out-filter by descriptor and in-filter by handle.
            assert_eq!(
                PfRemoveFiltersFromInterface(h_in, 0, std::ptr::null(), 1, out_raw.as_ptr().add(1)),
                ERROR_SUCCESS
            );
            assert_eq!(
                PfRemoveFiltersFromInterface(h_in, 0, std::ptr::null(), 1, out_raw.as_ptr().add(1)),
                err::ERROR_NOT_FOUND
            );
            assert_eq!(PfRemoveFilterHandles(h_in, 1, &fh_in), ERROR_SUCCESS);
            assert_eq!(
                PfRemoveFilterHandles(h_in, 1, &fh_in),
                err::ERROR_INVALID_HANDLE
            );

            // Both NULL interfaces -> PF_ACTION_FORWARD; same interface -> ERROR_INVALID_PARAMETER.
            assert_eq!(
                PfTestPacket(0, 0, 0, std::ptr::null(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_FORWARD);
            assert_eq!(
                PfTestPacket(
                    h_in,
                    h_in,
                    ack_new.len() as u32,
                    ack_new.as_ptr(),
                    &mut action
                ),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(PfDeleteInterface(h_in), ERROR_SUCCESS);
            assert_eq!(PfDeleteInterface(h_out), ERROR_SUCCESS);
        }
    }

    #[test]
    fn log_lifecycle_frames_and_event_signaling() {
        unsafe {
            // Ensure clean log state.
            let _ = PfDeleteLog();
            assert_eq!(PfDeleteLog(), err::ERROR_INVALID_HANDLE);

            // Invalid event handle rejected.
            assert_eq!(PfMakeLog(0x1234usize as HANDLE), err::ERROR_INVALID_HANDLE);

            let ev_obj = Arc::new(crate::handles::Event::new(true, false, None));
            let ev_handle = crate::handles::insert(ev_obj.clone());

            assert_eq!(PfMakeLog(ev_handle), ERROR_SUCCESS);
            assert_eq!(PfMakeLog(ev_handle), ERROR_ALREADY_ASSIGNED);

            use crate::kernel32::memory::{
                VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
            };
            let pages = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let buf1 = pages.cast::<u8>();
            let buf2 = buf1.add(1024);
            let mut logged = 99u32;
            let mut lost = 99u32;
            let mut used = 99u32;

            // Alignment and size negative checks.
            assert_eq!(
                PfSetLogBuffer(buf1, 32, 40, 1, &mut logged, &mut lost, &mut used),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(
                PfSetLogBuffer(buf1.add(1), 64, 40, 1, &mut logged, &mut lost, &mut used),
                ERROR_MAPPED_ALIGNMENT
            );
            assert_eq!(
                PfSetLogBuffer(buf1, 64, 32, 1, &mut logged, &mut lost, &mut used),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                PfSetLogBuffer(buf1, 64, 40, 2, &mut logged, &mut lost, &mut used),
                ERROR_INVALID_PARAMETER
            );

            // Valid log buffer attachment.
            assert_eq!(
                PfSetLogBuffer(buf1, 512, 40, 8, &mut logged, &mut lost, &mut used),
                ERROR_SUCCESS
            );
            assert_eq!((logged, lost, used), (0, 0, 0));

            let mut ih = 0usize;
            assert_eq!(
                PfCreateInterface(
                    0x2079,
                    PF_ACTION_DROP,
                    PF_ACTION_FORWARD,
                    TRUE,
                    TRUE,
                    &mut ih
                ),
                ERROR_SUCCESS
            );
            let pkt = make_ipv4_tcp([10, 1, 2, 3], [10, 4, 5, 6], 1234, 80, 0x02, 77, 0);
            let mut action = 0u32;
            assert_eq!(
                PfTestPacket(ih, 0, pkt.len() as u32, pkt.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);
            assert!(ev_obj.try_take());

            // Swap buffer and inspect logged PFLOGFRAME in buf1.
            assert_eq!(
                PfSetLogBuffer(buf2, 512, 40, 8, &mut logged, &mut lost, &mut used),
                ERROR_SUCCESS
            );
            assert_eq!(logged, 1);
            assert_eq!(lost, 0);
            assert!(used >= PFLOGFRAME_MIN_SIZE as u32);
            let f = buf1;
            assert!(f.add(0x00).cast::<i64>().read_unaligned() > EPOCH_DIFF_100NS as i64);
            assert_eq!(f.add(0x08).cast::<u32>().read_unaligned(), PFFT_FILTER);
            assert_eq!(f.add(0x0C).cast::<u32>().read_unaligned(), used);
            assert_eq!(f.add(0x16).cast::<u16>().read_unaligned(), 20);
            assert_eq!(f.add(0x18).cast::<u32>().read_unaligned(), 0x2079);
            assert_eq!(
                std::slice::from_raw_parts(f.add(PFLOGFRAME_HEADER_SIZE), 20),
                &pkt[..20]
            );

            // Reusing the same address must not redirect an outstanding log.
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            let replacement = VirtualAlloc(pages, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert_eq!(replacement, pages);
            assert_eq!(
                PfTestPacket(ih, 0, pkt.len() as u32, pkt.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert!(ev_obj.try_take());
            assert_eq!(
                replacement
                    .cast::<u8>()
                    .add(1024)
                    .cast::<u64>()
                    .read_unaligned(),
                0
            );
            assert_eq!(
                PfSetLogBuffer(
                    replacement.cast(),
                    512,
                    40,
                    8,
                    &mut logged,
                    &mut lost,
                    &mut used
                ),
                ERROR_SUCCESS
            );
            assert_eq!((logged, lost, used), (0, 1, 0));
            assert_eq!(VirtualFree(replacement, 0, MEM_RELEASE), TRUE);
            assert_eq!(PfDeleteInterface(ih), ERROR_SUCCESS);
            assert_eq!(PfDeleteLog(), ERROR_SUCCESS);
            assert_eq!(PfDeleteLog(), err::ERROR_INVALID_HANDLE);
            assert!(crate::handles::close(ev_handle));
        }
    }

    #[test]
    fn fragcache_single_port_and_negative_contracts() {
        unsafe {
            let mut h = 0usize;
            assert_eq!(
                PfCreateInterface(
                    0x207A,
                    PF_ACTION_FORWARD,
                    PF_ACTION_FORWARD,
                    FALSE,
                    TRUE,
                    &mut h
                ),
                ERROR_SUCCESS
            );

            let zero = [0u8; 4];
            let src_ip = [10, 10, 0, 1u8];
            let dst_ip = [10, 10, 0, 2u8];

            // Single-port wire-order filter (wDstPortHighRange == 0 -> htons(443)).
            let d_wire = encode_descriptor(
                0,
                11,
                PF_IPV4,
                &zero,
                &zero,
                &zero,
                &zero,
                FILTER_PROTO_TCP,
                0,
                0,
                443u16.to_be(),
                0,
                0,
            );
            // Host-order range filter (wDstPort == wDstPortHighRange == 8080).
            let d_range = encode_descriptor(
                0,
                12,
                PF_IPV4,
                &zero,
                &zero,
                &zero,
                &zero,
                FILTER_PROTO_TCP,
                0,
                0,
                8080,
                0,
                8080,
            );
            let mut both = Vec::with_capacity(2 * PF_FILTER_DESCRIPTOR_SIZE);
            both.extend_from_slice(&d_wire);
            both.extend_from_slice(&d_range);
            let mut handles = [0usize; 2];
            assert_eq!(
                PfAddFiltersToInterface(
                    h,
                    2,
                    both.as_ptr(),
                    0,
                    std::ptr::null(),
                    handles.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );

            // Wire-order single port 443 drops, port 444 forwards.
            let mut action = 99u32;
            let p443 = make_ipv4_tcp(src_ip, dst_ip, 50000, 443, 0x02, 1, 0);
            let p444 = make_ipv4_tcp(src_ip, dst_ip, 50000, 444, 0x02, 2, 0);
            assert_eq!(
                PfTestPacket(h, 0, p443.len() as u32, p443.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);
            assert_eq!(
                PfTestPacket(h, 0, p444.len() as u32, p444.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_FORWARD);

            // GF_FRAGCACHE: initial fragment (MF=1, offset=0) caches port 8080; trailing fragment inherits drop.
            assert_eq!(PfAddGlobalFilterToInterface(h, GF_FRAGCACHE), ERROR_SUCCESS);
            let frag0 = make_ipv4_tcp(src_ip, dst_ip, 50001, 8080, 0x10, 0x3344, 0x2000);
            let frag1 = make_ipv4_tcp(src_ip, dst_ip, 1, 2, 0x10, 0x3344, 0x0003);
            assert_eq!(
                PfTestPacket(h, 0, frag0.len() as u32, frag0.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);
            assert_eq!(
                PfTestPacket(h, 0, frag1.len() as u32, frag1.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);
            assert_eq!(
                PfRemoveGlobalFilterFromInterface(h, GF_FRAGCACHE),
                ERROR_SUCCESS
            );
            // After removing GF_FRAGCACHE, non-initial fragment has no cached port -> FORWARD.
            assert_eq!(
                PfTestPacket(h, 0, frag1.len() as u32, frag1.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_FORWARD);

            // Duplicate handle in PfRemoveFilterHandles fails transactionally (keeps both filters).
            let dup = [handles[0], handles[0]];
            assert_eq!(
                PfRemoveFilterHandles(h, 2, dup.as_ptr()),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(
                PfTestPacket(h, 0, p443.len() as u32, p443.as_ptr(), &mut action),
                ERROR_SUCCESS
            );
            assert_eq!(action, PF_ACTION_DROP);

            // Negative contracts: zero filters, IPv6 descriptor, bad protocol/range/flags, bad packets.
            assert_eq!(
                PfAddFiltersToInterface(
                    h,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut()
                ),
                PFERROR_NO_FILTERS_GIVEN
            );
            let d_v6 = encode_descriptor(
                0,
                1,
                PF_IPV6,
                &zero,
                &zero,
                &zero,
                &zero,
                FILTER_PROTO_TCP,
                0,
                0,
                0,
                0,
                0,
            );
            assert_eq!(
                PfAddFiltersToInterface(
                    h,
                    1,
                    d_v6.as_ptr(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut()
                ),
                ERROR_IPV6_NOT_IMPLEMENTED
            );
            let d_bad_range = encode_descriptor(
                0,
                1,
                PF_IPV4,
                &zero,
                &zero,
                &zero,
                &zero,
                FILTER_PROTO_TCP,
                0,
                0,
                9000,
                0,
                8000,
            );
            assert_eq!(
                PfAddFiltersToInterface(
                    h,
                    1,
                    d_bad_range.as_ptr(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(PfAddGlobalFilterToInterface(h, 77), ERROR_INVALID_PARAMETER);
            assert_eq!(
                PfRemoveGlobalFilterFromInterface(h, 77),
                ERROR_INVALID_PARAMETER
            );

            // Short packet (< 20 bytes), truncated TotalLength, invalid IP version, oversized cBytes.
            let short = [0x45u8; 12];
            assert_eq!(
                PfTestPacket(h, 0, short.len() as u32, short.as_ptr(), &mut action),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut trunc = p443.clone();
            trunc[2..4].copy_from_slice(&100u16.to_be_bytes());
            assert_eq!(
                PfTestPacket(h, 0, trunc.len() as u32, trunc.as_ptr(), &mut action),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut bad_ver = p443.clone();
            bad_ver[0] = 0x65;
            assert_eq!(
                PfTestPacket(h, 0, bad_ver.len() as u32, bad_ver.as_ptr(), &mut action),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                PfTestPacket(h, 0, 0x10000, p443.as_ptr(), &mut action),
                ERROR_INVALID_PARAMETER
            );

            // PfSetLogBuffer with no active log -> ERROR_INVALID_HANDLE.
            let _ = PfDeleteLog();
            let mut lb = [0u64; 16];
            let (mut lg, mut ls, mut us) = (0u32, 0u32, 0u32);
            assert_eq!(
                PfSetLogBuffer(
                    lb.as_mut_ptr().cast::<u8>(),
                    128,
                    40,
                    2,
                    &mut lg,
                    &mut ls,
                    &mut us
                ),
                err::ERROR_INVALID_HANDLE
            );

            assert_eq!(PfDeleteInterface(h), ERROR_SUCCESS);
        }
    }
}
