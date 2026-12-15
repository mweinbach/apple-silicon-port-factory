// Ported from Wine 11.23 dlls/nsi/ and dlls/nsiproxy.sys/ (LGPL-2.1-or-later)
//! `nsi.dll`: Network Store Interface (NSI) table queries backing Windows NDIS,
//! IPv4, IPv6, TCP, and UDP enumeration/parameter lookups on top of POSIX
//! `getifaddrs()` and Darwin `PF_ROUTE` `sysctl()` routing tables.
//!
//! Additional table and notification contracts adapted from Wine 12.0-rc2
//! dlls/nsi/nsi.c and include/wine/nsi.h. Copyright (C) 2021 Huw Davies.
//! These portions are licensed under LGPL-2.1-or-later.

use crate::types::{DWORD, GUID, HANDLE, LPVOID, WORD};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};

mod changes;
pub(super) mod endpoints;
pub(super) mod interfaces;
mod monitor;
mod neighbours;
mod notify;
pub(super) use notify::legacy_route_change;
pub(super) mod routes;
mod set;
mod stats;

pub(super) use changes::{
    change_snapshot, local_routes, ChangeKey, ChangeSnapshot, ChangeTable, ChangeTarget, LocalRoute,
};
use interfaces::{try_enumerate_host_interfaces, HostInterface};
pub(super) use monitor::{subscribe as watch_changes, Subscription as ChangeWatch};
pub(crate) use monitor::{watch_network_locations, NetworkLocationWatch};

mod retail;
mod security215;
pub use security215::{NsiGetObjectSecurity, NsiObjectSecurityParams, NsiSetObjectSecurity};
// @exports NsiGetObjectSecurity NsiSetObjectSecurity
pub(in crate::misc) mod change137;
pub use change137::{
    NsiDeregisterChangeNotification, NsiDeregisterChangeNotificationEx,
    NsiRegisterChangeNotification, NsiRegisterChangeNotificationEx,
};
// @exports NsiDeregisterChangeNotification NsiDeregisterChangeNotificationEx NsiRegisterChangeNotification NsiRegisterChangeNotificationEx
// @exports NsiAllocateAndGetPersistentDataWithMaskTable NsiEnumerateObjectsAllPersistentParametersWithMask
// @exports NsiFreePersistentDataWithMaskTable NsiGetAllPersistentParametersWithMask NsiSetAllPersistentParametersWithMask
pub use retail::*;
pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Winsock's address-list query exposes addresses and scope IDs, without
// prefix lengths, interface metrics or link counters. Keep only a keyed
// digest between polls and ignore changes in enumeration order.
fn unicast_digest(snapshot: &ChangeSnapshot) -> u64 {
    let mut addresses: Vec<_> = snapshot
        .keys()
        .filter_map(|key| match key.target {
            ChangeTarget::Address(address, scope) => Some((address, scope)),
            _ => None,
        })
        .collect();
    addresses.sort_unstable();
    monitor::fingerprint(&addresses)
}

pub(super) fn address_fingerprint(family: u16) -> Result<u64, u32> {
    change_snapshot(ChangeTable::Unicast, family).map(|snapshot| unicast_digest(&snapshot))
}

// Route keys include the prefix, egress interface, next hop and metric.
// A failed routing dump leaves the caller's prior digest intact.
pub(super) fn route_fingerprint(family: u16) -> Result<u64, u32> {
    change_snapshot(ChangeTable::Routes, family).map(|snapshot| monitor::fingerprint(&snapshot))
}

// ---------------------------------------------------------------------------
// Win32 error codes & NSI constants (wine/nsi.h, netiodef.h, ifdef.h, nldef.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_OUTOFMEMORY: DWORD = 14;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_IO_PENDING: DWORD = 997;
const ERROR_NOT_FOUND: DWORD = 1168;

pub const MIT_GUID: DWORD = 1;
pub const MIT_IF_LUID: DWORD = 2;

pub const NSI_PARAM_TYPE_RW: DWORD = 0;
pub const NSI_PARAM_TYPE_DYNAMIC: DWORD = 1;
pub const NSI_PARAM_TYPE_STATIC: DWORD = 2;

// NDIS tables
pub const NSI_NDIS_IFINFO_TABLE: DWORD = 0;
pub const NSI_NDIS_INDEX_LUID_TABLE: DWORD = 2;

// IP (IPv4 / IPv6) tables
pub const NSI_IP_COMPARTMENT_TABLE: DWORD = 2;
pub const NSI_IP_ICMPSTATS_TABLE: DWORD = 3;
pub const NSI_IP_IPSTATS_TABLE: DWORD = 6;
pub const NSI_IP_INTERFACE_TABLE: DWORD = 7;
pub const NSI_IP_UNICAST_TABLE: DWORD = 10;
pub const NSI_IP_NEIGHBOUR_TABLE: DWORD = 11;
pub const NSI_IP_FORWARD_TABLE: DWORD = 16;

// TCP tables
pub const NSI_TCP_STATS_TABLE: DWORD = 0;
pub const NSI_TCP_ALL_TABLE: DWORD = 3;
pub const NSI_TCP_ESTAB_TABLE: DWORD = 4;
pub const NSI_TCP_LISTEN_TABLE: DWORD = 5;

// UDP tables
pub const NSI_UDP_STATS_TABLE: DWORD = 0;
pub const NSI_UDP_ENDPOINT_TABLE: DWORD = 1;

pub const IF_MAX_STRING_SIZE: usize = 256;
pub const IF_MAX_PHYS_ADDRESS_LENGTH: usize = 32;
pub const SCOPE_LEVEL_COUNT: usize = 16;

// Interface types (ipifcons.h)
pub(super) const IF_TYPE_OTHER: u32 = 1;
pub(super) const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
pub(super) const IF_TYPE_PPP: u32 = 23;
pub(super) const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
pub(super) const IF_TYPE_IEEE80211: u32 = 71;

// Admin / oper / media / access / connection enums (ifdef.h)
const NET_IF_ADMIN_STATUS_UP: u32 = 1;
const NET_IF_ADMIN_STATUS_DOWN: u32 = 2;
const NET_IF_OPER_STATUS_UP: u32 = 1;
const NET_IF_OPER_STATUS_DOWN: u32 = 2;
const MEDIA_CONNECT_STATE_CONNECTED: u32 = 1;
const MEDIA_CONNECT_STATE_DISCONNECTED: u32 = 2;
const NET_IF_ACCESS_LOOPBACK: u32 = 1;
const NET_IF_ACCESS_BROADCAST: u32 = 2;
const NET_IF_ACCESS_POINT_TO_POINT: u32 = 3;
const NET_IF_CONNECTION_DEDICATED: u32 = 1;

// NLDEF enums (nldef.h)
const IP_PREFIX_ORIGIN_MANUAL: u32 = 1;
const IP_PREFIX_ORIGIN_WELL_KNOWN: u32 = 2;
const IP_SUFFIX_ORIGIN_MANUAL: u32 = 1;
const IP_SUFFIX_ORIGIN_WELL_KNOWN: u32 = 2;
const IP_DAD_STATE_PREFERRED: u32 = 4;
const NLRO_MANUAL: u32 = 0;
const NLRO_WELL_KNOWN: u32 = 1;
const MIB_IPPROTO_LOCAL: u32 = 2;
const MIB_IPPROTO_NETMGMT: u32 = 3;
const ROUTER_DISCOVERY_DHCP: u32 = 2;
const LINK_LOCAL_DELAYED: u32 = 1;

// ---------------------------------------------------------------------------
// NPI module identifiers (netiodef.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NpiModuleId {
    pub length: WORD,
    pub _pad: WORD,
    pub module_type: DWORD,
    pub guid: GUID,
}

const fn make_ms_module_id(suffix: u32) -> NpiModuleId {
    NpiModuleId {
        length: size_of::<NpiModuleId>() as WORD,
        _pad: 0,
        module_type: MIT_GUID,
        guid: GUID {
            data1: 0xEB00_4A00 + suffix,
            data2: 0x9B1A,
            data3: 0x11D4,
            data4: [0x91, 0x23, 0x00, 0x50, 0x04, 0x77, 0x59, 0xBC],
        },
    }
}

pub const NPI_MS_IPV4_MODULEID: NpiModuleId = make_ms_module_id(0x00);
pub const NPI_MS_IPV6_MODULEID: NpiModuleId = make_ms_module_id(0x01);
pub const NPI_MS_UDP_MODULEID: NpiModuleId = make_ms_module_id(0x02);
pub const NPI_MS_TCP_MODULEID: NpiModuleId = make_ms_module_id(0x03);
pub const NPI_MS_NDIS_MODULEID: NpiModuleId = make_ms_module_id(0x11);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NsiModuleKind {
    Ndis,
    Ipv4,
    Ipv6,
    Tcp,
    Udp,
}

fn identify_module(m: &NpiModuleId) -> Option<NsiModuleKind> {
    if m.module_type != MIT_GUID {
        return None;
    }
    let g = &m.guid;
    if g.data2 != 0x9B1A
        || g.data3 != 0x11D4
        || g.data4 != [0x91, 0x23, 0x00, 0x50, 0x04, 0x77, 0x59, 0xBC]
    {
        return None;
    }
    match g.data1 {
        0xEB00_4A00 => Some(NsiModuleKind::Ipv4),
        0xEB00_4A01 => Some(NsiModuleKind::Ipv6),
        0xEB00_4A02 => Some(NsiModuleKind::Udp),
        0xEB00_4A03 => Some(NsiModuleKind::Tcp),
        0xEB00_4A11 => Some(NsiModuleKind::Ndis),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// NSI ABI parameter structures (wine/nsi.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiEnumerateAllEx {
    pub unknown: [*mut c_void; 2],
    pub module: *const NpiModuleId,
    pub table: usize,
    pub first_arg: u32,
    pub second_arg: u32,
    pub key_data: *mut c_void,
    pub key_size: u32,
    pub rw_data: *mut c_void,
    pub rw_size: u32,
    pub dynamic_data: *mut c_void,
    pub dynamic_size: u32,
    pub static_data: *mut c_void,
    pub static_size: u32,
    pub count: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiGetAllParametersEx {
    pub unknown: [*mut c_void; 2],
    pub module: *const NpiModuleId,
    pub table: usize,
    pub first_arg: u32,
    pub unknown2: u32,
    pub key: *const c_void,
    pub key_size: u32,
    pub rw_data: *mut c_void,
    pub rw_size: u32,
    pub dynamic_data: *mut c_void,
    pub dynamic_size: u32,
    pub static_data: *mut c_void,
    pub static_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiGetParameterEx {
    pub unknown: [*mut c_void; 2],
    pub module: *const NpiModuleId,
    pub table: usize,
    pub first_arg: u32,
    pub unknown2: u32,
    pub key: *const c_void,
    pub key_size: u32,
    pub param_type: usize,
    pub data: *mut c_void,
    pub data_size: u32,
    pub data_offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiRequestChangeNotificationEx {
    pub unk: DWORD,
    pub module: *const NpiModuleId,
    pub table: usize,
    pub ovr: LPVOID,
    pub handle: *mut HANDLE,
}

// lib32/netio.def: NsiSetAllParametersEx@4 / NsiSetParameterEx@4.
// Header layout mirrors NsiGetAllParametersEx / NsiGetParameterEx with
// store (0x20) and action (0x24), matching nsiproxy IOCTL 0x120013.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiSetAllParametersEx {
    pub unknown: [*mut c_void; 2],
    pub module: *const NpiModuleId,
    pub table: usize,
    pub store: u32,
    pub action: u32,
    pub key: *const c_void,
    pub key_size: u32,
    pub rw_data: *const c_void,
    pub rw_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiSetParameterEx {
    pub unknown: [*mut c_void; 2],
    pub module: *const NpiModuleId,
    pub table: usize,
    pub store: u32,
    pub action: u32,
    pub key: *const c_void,
    pub key_size: u32,
    pub param_type: usize,
    pub data: *const c_void,
    pub data_size: u32,
    pub data_offset: u32,
}

// ---------------------------------------------------------------------------
// Table entry ABI structs (wine/nsi.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IfCountedString {
    pub length: u16,
    pub string: [u16; IF_MAX_STRING_SIZE + 1],
}

impl Default for IfCountedString {
    fn default() -> Self {
        Self {
            length: 0,
            string: [0u16; IF_MAX_STRING_SIZE + 1],
        }
    }
}

impl IfCountedString {
    fn from_str(s: &str) -> Self {
        let mut out = Self::default();
        let mut n = 0usize;
        for u in s.encode_utf16().take(IF_MAX_STRING_SIZE) {
            out.string[n] = u;
            n += 1;
        }
        out.string[n] = 0;
        out.length = (n * size_of::<u16>()) as u16;
        out
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IfPhysicalAddress {
    pub length: u16,
    pub address: [u8; IF_MAX_PHYS_ADDRESS_LENGTH],
}

impl Default for IfPhysicalAddress {
    fn default() -> Self {
        Self {
            length: 0,
            address: [0u8; IF_MAX_PHYS_ADDRESS_LENGTH],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiNdisIfinfoRw {
    pub network_guid: GUID,
    pub admin_status: u32,
    pub alias: IfCountedString,
    pub phys_addr: IfPhysicalAddress,
    pub pad: u16,
    pub name2: IfCountedString,
    pub unk: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiNdisIfinfoDynamic {
    pub oper_status: u32,
    pub flags: u32,
    pub media_conn_state: u32,
    pub unk: u32,
    pub mtu: u32,
    pub _pad: u32,
    pub xmit_speed: u64,
    pub rcv_speed: u64,
    pub unk2: [u64; 3],
    pub in_discards: u64,
    pub in_errors: u64,
    pub in_octets: u64,
    pub in_ucast_pkts: u64,
    pub in_mcast_pkts: u64,
    pub in_bcast_pkts: u64,
    pub out_octets: u64,
    pub out_ucast_pkts: u64,
    pub out_mcast_pkts: u64,
    pub out_bcast_pkts: u64,
    pub out_errors: u64,
    pub out_discards: u64,
    pub in_ucast_octs: u64,
    pub in_mcast_octs: u64,
    pub in_bcast_octs: u64,
    pub out_ucast_octs: u64,
    pub out_mcast_octs: u64,
    pub out_bcast_octs: u64,
    pub unk4: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiNdisIfinfoStatic {
    pub if_index: u32,
    pub descr: IfCountedString,
    pub if_type: u32,
    pub access_type: u32,
    pub unk: u32,
    pub conn_type: u32,
    pub if_guid: GUID,
    pub conn_present: u16,
    pub perm_phys_addr: IfPhysicalAddress,
    pub flags: u32,
    pub media_type: u32,
    pub phys_medium_type: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpCmptRw {
    pub not_forwarding: u32,
    pub unk: u32,
    pub default_ttl: u32,
    pub unk2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpCmptDynamic {
    pub num_ifs: u32,
    pub num_routes: u32,
    pub unk: u32,
    pub num_addrs: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiIpIcmpstatsDynamic {
    pub in_msgs: u32,
    pub in_errors: u32,
    pub in_type_counts: [u32; 256],
    pub out_msgs: u32,
    pub out_errors: u32,
    pub out_type_counts: [u32; 256],
}

impl Default for NsiIpIcmpstatsDynamic {
    fn default() -> Self {
        Self {
            in_msgs: 0,
            in_errors: 0,
            in_type_counts: [0u32; 256],
            out_msgs: 0,
            out_errors: 0,
            out_type_counts: [0u32; 256],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpIpstatsDynamic {
    pub unk: [u32; 4],
    pub in_recv: u64,
    pub in_octets: u64,
    pub fwd_dgrams: u64,
    pub in_delivers: u64,
    pub out_reqs: u64,
    pub unk2: u64,
    pub unk3: u64,
    pub out_octets: u64,
    pub unk4: [u64; 6],
    pub in_hdr_errs: u64,
    pub in_addr_errs: u32,
    pub in_unk_protos: u32,
    pub unk5: u32,
    pub reasm_reqds: u32,
    pub reasm_oks: u32,
    pub reasm_fails: u32,
    pub in_discards: u32,
    pub out_no_routes: u32,
    pub out_discards: u32,
    pub routing_discards: u32,
    pub frag_oks: u32,
    pub frag_fails: u32,
    pub frag_creates: u32,
    pub unk6: [u32; 7],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpIpstatsStatic {
    pub reasm_timeout: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NsiIpv4UnicastKey {
    pub luid: u64,
    pub addr: [u8; 4],
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NsiIpv6UnicastKey {
    pub luid: u64,
    pub addr: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpUnicastRw {
    pub preferred_lifetime: u32,
    pub valid_lifetime: u32,
    pub prefix_origin: u32,
    pub suffix_origin: u32,
    pub on_link_prefix: u32,
    pub unk: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpUnicastDynamic {
    pub scope_id: u32,
    pub dad_state: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpUnicastStatic {
    pub creation_time: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NsiIpv4NeighbourKey {
    pub luid: u64,
    pub luid2: u64,
    pub addr: [u8; 4],
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NsiIpv6NeighbourKey {
    pub luid: u64,
    pub luid2: u64,
    pub addr: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpNeighbourRw {
    pub phys_addr: [u8; IF_MAX_PHYS_ADDRESS_LENGTH],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpNeighbourDynamic {
    pub state: u32,
    pub time: u32,
    pub is_router: u8,
    pub is_unreachable: u8,
    pub phys_addr_len: u16,
    pub unk: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NsiIpv4ForwardKey {
    pub unk: u32,
    pub prefix: [u8; 4],
    pub prefix_len: u8,
    pub unk2: [u8; 3],
    pub unk3: [u32; 3],
    pub luid: u64,
    pub luid2: u64,
    pub next_hop: [u8; 4],
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NsiIpv6ForwardKey {
    pub unk: u32,
    pub prefix: [u8; 16],
    pub prefix_len: u8,
    pub unk2: [u8; 3],
    pub unk3: [u32; 3],
    pub pad: u32,
    pub luid: u64,
    pub luid2: u64,
    pub next_hop: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpForwardRw {
    pub site_prefix_len: u32,
    pub valid_lifetime: u32,
    pub preferred_lifetime: u32,
    pub metric: u32,
    pub protocol: u32,
    pub loopback: u8,
    pub autoconf: u8,
    pub publish: u8,
    pub immortal: u8,
    pub unk: [u8; 4],
    pub unk2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpv4ForwardDynamic {
    pub age: u32,
    pub unk: [u32; 3],
    pub addr2: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpv6ForwardDynamic {
    pub age: u32,
    pub unk: [u32; 3],
    pub addr2: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpForwardStatic {
    pub origin: u32,
    pub if_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpInterfaceRw {
    pub unk1: [u32; 5],
    pub router_discovery_behaviour: u32,
    pub unk2: u32,
    pub metric: u32,
    pub base_reachable_time: u32,
    pub retransmit_time: u32,
    pub path_mtu_discovery_timeout: u32,
    pub dad_transmits: u32,
    pub link_local_address_behavior: u32,
    pub link_local_address_timeout: u32,
    pub zone_indices: [u32; SCOPE_LEVEL_COUNT],
    pub mtu: u32,
    pub site_prefix_len: u32,
    pub unk3: [u32; 28],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpInterfaceDynamic {
    pub if_index: u32,
    pub unk1: u32,
    pub supports_wakeup_patterns: u32,
    pub reachable_time: u32,
    pub connected: u32,
    pub unk2: [u32; 3],
    pub transmit_offload: u8,
    pub _pad: [u8; 3],
    pub unk3: [u32; 13],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiIpInterfaceStatic {
    pub unk: [u32; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiTcpStatsDynamic {
    pub active_opens: u32,
    pub passive_opens: u32,
    pub attempt_fails: u32,
    pub est_rsts: u32,
    pub cur_est: u32,
    pub pad: u32,
    pub in_segs: u64,
    pub out_segs: u64,
    pub retrans_segs: u32,
    pub out_rsts: u32,
    pub in_errs: u32,
    pub num_conns: u32,
    pub unk: [u32; 12],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiTcpStatsStatic {
    pub rto_algo: u32,
    pub rto_min: u32,
    pub rto_max: u32,
    pub max_conns: u32,
    pub unk: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiTcpConnKey {
    pub local: [u8; 28],
    pub remote: [u8; 28],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiTcpConnDynamic {
    pub state: u32,
    pub unk: [u32; 5],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiTcpConnStatic {
    pub unk: [u32; 3],
    pub pid: u32,
    pub create_time: u64,
    pub mod_info: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiUdpStatsDynamic {
    pub in_dgrams: u64,
    pub no_ports: u32,
    pub in_errs: u32,
    pub out_dgrams: u64,
    pub num_addrs: u32,
    pub unk: [u32; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiUdpEndpointKey {
    pub local: [u8; 28],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NsiUdpEndpointStatic {
    pub pid: u32,
    pub unk: u32,
    pub create_time: u64,
    pub flags: u32,
    pub unk2: u32,
    pub mod_info: u64,
}

// ---------------------------------------------------------------------------
// Host network snapshot (POSIX getifaddrs + Darwin sysctl routes)
// ---------------------------------------------------------------------------

pub(super) fn make_luid(if_type: u32, if_index: u32) -> u64 {
    ((if_type as u64) << 48) | (((if_index as u64) & 0x00FF_FFFF) << 24)
}

// Share NSI identities with the corresponding IP Helper conversion APIs.
pub(super) fn if_guid(name: &str, index: u32) -> GUID {
    deterministic_guid(0x4946_4755, name, index)
}

pub(super) fn network_guid(name: &str, index: u32) -> GUID {
    deterministic_guid(0x4E45_5447, name, index)
}

fn deterministic_guid(tag: u32, name: &str, index: u32) -> GUID {
    // Stable FNV-1a-derived GUID so repeated NSI queries return identical GUIDs.
    let mut h1: u64 = 0xCBF2_9CE4_8422_2325 ^ (tag as u64);
    let mut h2: u64 = 0xAF63_DC4C_8601_EC8C ^ ((index as u64) << 32);
    for &b in name.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01B3);
        h2 ^= (b as u64).wrapping_mul(0x9E37_79B9);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01B3);
    }
    let b1 = h1.to_le_bytes();
    let b2 = h2.to_le_bytes();
    GUID {
        data1: u32::from_le_bytes([b1[0], b1[1], b1[2], b1[3]]),
        data2: u16::from_le_bytes([b1[4], b1[5]]),
        data3: (u16::from_le_bytes([b1[6], b1[7]]) & 0x0FFF) | 0x4000,
        data4: [
            (b2[0] & 0x3F) | 0x80,
            b2[1],
            b2[2],
            b2[3],
            b2[4],
            b2[5],
            b2[6],
            b2[7],
        ],
    }
}

pub(super) const DARWIN_RT_MSGHDR_LEN: usize = 92;
pub(super) const DARWIN_RTM_VERSION: u8 = 5;
pub(super) const DARWIN_RTF_UP: i32 = 0x1;
pub(super) const DARWIN_RTF_GATEWAY: i32 = 0x2;
pub(super) const DARWIN_RTF_HOST: i32 = 0x4;
pub(super) const DARWIN_RTF_REJECT: i32 = 0x8;
pub(super) const DARWIN_RTF_BLACKHOLE: i32 = 0x1000;
pub(super) const DARWIN_RTF_WASCLONED: i32 = 0x2_0000;
pub(super) const DARWIN_RTF_IFSCOPE: i32 = 0x100_0000;
pub(super) const DARWIN_RTA_DST: i32 = 0x1;
pub(super) const DARWIN_RTA_GATEWAY: i32 = 0x2;
pub(super) const DARWIN_RTA_NETMASK: i32 = 0x4;
pub(super) const DARWIN_AF_INET: u8 = 2;
pub(super) const DARWIN_AF_LINK: u8 = 18;
pub(super) const DARWIN_AF_INET6: u8 = 30;

pub(super) fn darwin_sa_step(sa_len: u8) -> usize {
    let n = sa_len as usize;
    if n == 0 {
        4
    } else {
        (n + 3) & !3
    }
}

fn sysctl_rt_query(af: i32, operation: i32, flags: i32) -> Result<Vec<u8>, u32> {
    sysctl_query([libc::CTL_NET, libc::PF_ROUTE, 0, af, operation, flags])
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sysctl_query<const N: usize>(mut mib: [i32; N]) -> Result<Vec<u8>, u32> {
    sysctl_query_limited(&mut mib, usize::MAX)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sysctl_query_limited(mib: &mut [i32], limit: usize) -> Result<Vec<u8>, u32> {
    for _ in 0..3 {
        let mut needed: libc::size_t = 0;
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut needed,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return Err(crate::types::errno_to_win32(crate::types::last_errno()));
        }
        if needed == 0 {
            return Ok(Vec::new());
        }
        if needed > limit {
            return Err(ERROR_OUTOFMEMORY);
        }
        let capacity = needed.saturating_add(needed / 4).max(1024).min(limit);
        let mut buf = Vec::new();
        buf.try_reserve_exact(capacity).map_err(|_| ERROR_OUTOFMEMORY)?;
        buf.resize(capacity, 0u8);
        let mut actual = buf.len();
        let rc2 = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buf.as_mut_ptr().cast(),
                &mut actual,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc2 == 0 {
            if actual > buf.len() {
                return Err(crate::types::err::ERROR_INVALID_DATA);
            }
            buf.truncate(actual);
            return Ok(buf);
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
        if errno != libc::ENOMEM {
            return Err(crate::types::errno_to_win32(errno));
        }
    }
    Err(ERROR_OUTOFMEMORY)
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn sysctl_query<const N: usize>(_mib: [i32; N]) -> Result<Vec<u8>, u32> {
    Err(ERROR_NOT_SUPPORTED)
}

// ---------------------------------------------------------------------------
// Generic row model for all NSI tables
// ---------------------------------------------------------------------------

struct TableRow {
    key: Vec<u8>,
    rw: Vec<u8>,
    dynamic: Vec<u8>,
    static_data: Vec<u8>,
}

struct TableSpec {
    not_found_err: DWORD,
    rows: Vec<TableRow>,
}

impl TableSpec {
    unsafe fn row(&self, key: *const c_void, key_size: usize) -> Result<&TableRow, DWORD> {
        let key = if key_size == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(key.cast::<u8>(), key_size)
        };
        self.rows
            .iter()
            .find(|row| row.key == key)
            .ok_or(self.not_found_err)
    }
}

// Validate the full request against the table's accepted column layouts
// before asking a host provider for data or allocating guest buffers. In
// particular, a denied sysctl must not mask an invalid caller-supplied size.
#[derive(Clone, Copy)]
enum Query {
    Enumerate([usize; 4]),
    Row([usize; 4]),
    Field {
        key_size: usize,
        kind: usize,
        end: usize,
    },
}

impl Query {
    fn check(
        self,
        key: usize,
        rw: &[usize],
        dynamic: &[usize],
        fixed: &[usize],
    ) -> Result<(), DWORD> {
        let valid = match self {
            Self::Enumerate(widths) | Self::Row(widths) => {
                let key_optional = matches!(self, Self::Enumerate(_));
                (widths[0] == key || (key_optional && widths[0] == 0))
                    && size_allowed(widths[1], rw)
                    && size_allowed(widths[2], dynamic)
                    && size_allowed(widths[3], fixed)
            }
            Self::Field {
                key_size,
                kind,
                end,
            } => {
                let sizes = match DWORD::try_from(kind) {
                    Ok(NSI_PARAM_TYPE_RW) => rw,
                    Ok(NSI_PARAM_TYPE_DYNAMIC) => dynamic,
                    Ok(NSI_PARAM_TYPE_STATIC) => fixed,
                    _ => return Err(ERROR_INVALID_PARAMETER),
                };
                key_size == key && sizes.iter().any(|&size| end <= size)
            }
        };
        if valid {
            Ok(())
        } else {
            Err(ERROR_INVALID_PARAMETER)
        }
    }
}

unsafe fn query_table(
    module: *const NpiModuleId,
    table: usize,
    query: Query,
) -> Result<TableSpec, DWORD> {
    if module.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let table = DWORD::try_from(table).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if crate::kernel32::memory::inaccessible(module as usize, size_of::<NpiModuleId>(), false).is_some() {
        return Err(crate::types::err::ERROR_NOACCESS);
    }
    let kind = identify_module(&module.read_unaligned()).ok_or(ERROR_NOT_SUPPORTED)?;
    security215::check_read(kind, table)?;
    build_table(kind, table, query)
}

unsafe fn copy_rows(rows: &[TableRow], columns: [*mut c_void; 4], widths: [usize; 4]) {
    for (i, row) in rows.iter().enumerate() {
        let data = [&row.key, &row.rw, &row.dynamic, &row.static_data];
        for column in 0..4 {
            let size = widths[column];
            if size > 0 {
                write_slice_padded(
                    columns[column].cast::<u8>().add(size * i),
                    size,
                    data[column],
                );
            }
        }
    }
}

/// Marker trait for `#[repr(C)]` NSI structs verified to contain zero implicit
/// alignment or tail padding bytes, so reading their raw byte representation is
/// sound and never observes uninitialized padding.
unsafe trait NoPadding: Copy {}

unsafe impl NoPadding for NsiNdisIfinfoRw {}
unsafe impl NoPadding for NsiNdisIfinfoDynamic {}
unsafe impl NoPadding for NsiNdisIfinfoStatic {}
unsafe impl NoPadding for NsiIpCmptRw {}
unsafe impl NoPadding for NsiIpCmptDynamic {}
unsafe impl NoPadding for NsiIpIcmpstatsDynamic {}
unsafe impl NoPadding for NsiIpIpstatsDynamic {}
unsafe impl NoPadding for NsiIpIpstatsStatic {}
unsafe impl NoPadding for NsiIpInterfaceRw {}
unsafe impl NoPadding for NsiIpInterfaceDynamic {}
unsafe impl NoPadding for NsiIpInterfaceStatic {}
unsafe impl NoPadding for NsiIpv4UnicastKey {}
unsafe impl NoPadding for NsiIpv6UnicastKey {}
unsafe impl NoPadding for NsiIpUnicastRw {}
unsafe impl NoPadding for NsiIpUnicastDynamic {}
unsafe impl NoPadding for NsiIpUnicastStatic {}
unsafe impl NoPadding for NsiIpv4NeighbourKey {}
unsafe impl NoPadding for NsiIpv6NeighbourKey {}
unsafe impl NoPadding for NsiIpNeighbourRw {}
unsafe impl NoPadding for NsiIpNeighbourDynamic {}
unsafe impl NoPadding for NsiIpv4ForwardKey {}
unsafe impl NoPadding for NsiIpv6ForwardKey {}
unsafe impl NoPadding for NsiIpForwardRw {}
unsafe impl NoPadding for NsiIpv4ForwardDynamic {}
unsafe impl NoPadding for NsiIpv6ForwardDynamic {}
unsafe impl NoPadding for NsiIpForwardStatic {}
unsafe impl NoPadding for NsiTcpStatsDynamic {}
unsafe impl NoPadding for NsiTcpStatsStatic {}
unsafe impl NoPadding for NsiUdpStatsDynamic {}
unsafe impl NoPadding for NsiTcpConnKey {}
unsafe impl NoPadding for NsiTcpConnDynamic {}
unsafe impl NoPadding for NsiTcpConnStatic {}
unsafe impl NoPadding for NsiUdpEndpointKey {}
unsafe impl NoPadding for NsiUdpEndpointStatic {}

fn struct_to_bytes<T: NoPadding>(val: &T) -> Vec<u8> {
    let ptr = (val as *const T) as *const u8;
    let slice = unsafe { std::slice::from_raw_parts(ptr, size_of::<T>()) };
    slice.to_vec()
}

fn size_allowed(req: usize, allowed: &[usize]) -> bool {
    req == 0 || allowed.contains(&req)
}

fn build_ndis_ifinfo_row(iface: &HostInterface) -> TableRow {
    let mut phys = IfPhysicalAddress::default();
    let copy_len = iface.mac_len.min(IF_MAX_PHYS_ADDRESS_LENGTH);
    phys.length = copy_len as u16;
    phys.address[..copy_len].copy_from_slice(&iface.mac[..copy_len]);

    let alias = IfCountedString::from_str(&iface.name);
    let rw = NsiNdisIfinfoRw {
        network_guid: network_guid(&iface.name, iface.index),
        admin_status: if iface.is_up() {
            NET_IF_ADMIN_STATUS_UP
        } else {
            NET_IF_ADMIN_STATUS_DOWN
        },
        alias,
        phys_addr: phys,
        pad: 0,
        name2: alias,
        unk: 0,
    };

    let connected = iface.connected();
    let counters = &iface.counters;
    let dynamic = NsiNdisIfinfoDynamic {
        oper_status: if connected {
            NET_IF_OPER_STATUS_UP
        } else {
            NET_IF_OPER_STATUS_DOWN
        },
        flags: if connected { 0 } else { 2 },
        media_conn_state: if connected {
            MEDIA_CONNECT_STATE_CONNECTED
        } else {
            MEDIA_CONNECT_STATE_DISCONNECTED
        },
        unk: 0,
        mtu: iface.mtu,
        xmit_speed: iface.speed,
        rcv_speed: iface.speed,
        in_octets: counters[0],
        in_ucast_pkts: counters[1],
        in_mcast_pkts: counters[2],
        in_discards: counters[3],
        in_errors: counters[4],
        out_octets: counters[9],
        out_ucast_pkts: counters[10],
        out_mcast_pkts: counters[11],
        out_discards: counters[12],
        out_errors: counters[13],
        ..Default::default()
    };

    let (media_type, phys_medium_type, access_type) = iface.media();
    let stat = NsiNdisIfinfoStatic {
        if_index: iface.index,
        descr: IfCountedString::from_str(&iface.name),
        if_type: iface.if_type,
        access_type,
        unk: 0,
        conn_type: NET_IF_CONNECTION_DEDICATED,
        if_guid: iface.guid(),
        conn_present: if iface.is_loopback() { 0 } else { 1 },
        perm_phys_addr: phys,
        flags: if iface.is_loopback() { 0 } else { 1 },
        media_type,
        phys_medium_type,
    };

    TableRow {
        key: iface.luid().to_le_bytes().to_vec(),
        rw: struct_to_bytes(&rw),
        dynamic: struct_to_bytes(&dynamic),
        static_data: struct_to_bytes(&stat),
    }
}

fn build_table(module: NsiModuleKind, table: DWORD, query: Query) -> Result<TableSpec, DWORD> {
    const NDIS_RW_SIZES: &[usize] = &[
        offset_of!(NsiNdisIfinfoRw, name2),
        offset_of!(NsiNdisIfinfoRw, unk),
        size_of::<NsiNdisIfinfoRw>(),
    ];
    const NDIS_DYN_SIZES: &[usize] = &[size_of::<NsiNdisIfinfoDynamic>()];
    const NDIS_STAT_SIZES: &[usize] = &[size_of::<NsiNdisIfinfoStatic>()];
    const LUID_SIZES: &[usize] = &[size_of::<u64>()];
    const CMPT_RW_SIZES: &[usize] = &[12, size_of::<NsiIpCmptRw>()];
    const CMPT_DYN_SIZES: &[usize] = &[size_of::<NsiIpCmptDynamic>()];
    const ICMP_DYN_SIZES: &[usize] = &[size_of::<NsiIpIcmpstatsDynamic>()];
    const IPSTATS_DYN_SIZES: &[usize] = &[size_of::<NsiIpIpstatsDynamic>()];
    const IPSTATS_STAT_SIZES: &[usize] = &[size_of::<NsiIpIpstatsStatic>()];
    const IP_IF_RW_SIZES: &[usize] = &[size_of::<NsiIpInterfaceRw>()];
    const IP_IF_DYN_SIZES: &[usize] = &[size_of::<NsiIpInterfaceDynamic>()];
    const IP_IF_STAT_SIZES: &[usize] = &[size_of::<NsiIpInterfaceStatic>()];
    const UNICAST_RW_SIZES: &[usize] = &[20, 24, size_of::<NsiIpUnicastRw>()];
    const UNICAST_DYN_SIZES: &[usize] = &[size_of::<NsiIpUnicastDynamic>()];
    const UNICAST_STAT_SIZES: &[usize] = &[size_of::<NsiIpUnicastStatic>()];
    const NEIGH_RW_SIZES: &[usize] = &[size_of::<NsiIpNeighbourRw>()];
    const NEIGH_DYN_SIZES: &[usize] = &[size_of::<NsiIpNeighbourDynamic>()];
    const FWD_RW_SIZES: &[usize] = &[
        offset_of!(NsiIpForwardRw, unk),
        offset_of!(NsiIpForwardRw, unk2),
        size_of::<NsiIpForwardRw>(),
    ];
    const FWD_V4_DYN_SIZES: &[usize] = &[
        size_of::<NsiIpv4ForwardDynamic>() - 12,
        size_of::<NsiIpv4ForwardDynamic>(),
    ];
    const FWD_V6_DYN_SIZES: &[usize] = &[
        size_of::<NsiIpv6ForwardDynamic>() - 12,
        size_of::<NsiIpv6ForwardDynamic>(),
    ];
    const FWD_STAT_SIZES: &[usize] = &[size_of::<NsiIpForwardStatic>()];
    const TCP_STATS_DYN_SIZES: &[usize] = &[size_of::<NsiTcpStatsDynamic>()];
    const TCP_STATS_STAT_SIZES: &[usize] = &[size_of::<NsiTcpStatsStatic>()];
    const TCP_CONN_DYN_SIZES: &[usize] = &[size_of::<NsiTcpConnDynamic>()];
    const TCP_CONN_STAT_SIZES: &[usize] = &[size_of::<NsiTcpConnStatic>()];
    const UDP_STATS_DYN_SIZES: &[usize] = &[size_of::<NsiUdpStatsDynamic>()];
    const UDP_EP_STAT_SIZES: &[usize] = &[size_of::<NsiUdpEndpointStatic>()];

    match (module, table) {
        (NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE) => {
            query.check(size_of::<u64>(), NDIS_RW_SIZES, NDIS_DYN_SIZES, NDIS_STAT_SIZES)?;
            let dynamic = match query {
                Query::Enumerate(widths) | Query::Row(widths) => widths[2] != 0,
                Query::Field { kind, .. } => kind == NSI_PARAM_TYPE_DYNAMIC as usize,
            };
            let ifaces = if dynamic {
                interfaces::try_enumerate_interface_stats()?
            } else {
                try_enumerate_host_interfaces()?
            };
            let rows = ifaces.iter().map(build_ndis_ifinfo_row).collect();
            Ok(TableSpec {
                not_found_err: ERROR_FILE_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ndis, NSI_NDIS_INDEX_LUID_TABLE) => {
            query.check(size_of::<u32>(), &[], &[], LUID_SIZES)?;
            let ifaces = try_enumerate_host_interfaces()?;
            let rows = ifaces
                .iter()
                .map(|iface| TableRow {
                    key: iface.index.to_le_bytes().to_vec(),
                    rw: Vec::new(),
                    dynamic: Vec::new(),
                    static_data: iface.luid().to_le_bytes().to_vec(),
                })
                .collect();
            Ok(TableSpec {
                not_found_err: ERROR_FILE_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE)
        | (NsiModuleKind::Ipv6, NSI_IP_COMPARTMENT_TABLE) => {
            query.check(size_of::<u32>(), CMPT_RW_SIZES, CMPT_DYN_SIZES, &[])?;
            let is_v4 = module == NsiModuleKind::Ipv4;
            let ifaces = try_enumerate_host_interfaces()?;
            let num_addrs: u32 = if is_v4 {
                ifaces.iter().map(|i| i.ipv4.len() as u32).sum()
            } else {
                ifaces.iter().map(|i| i.ipv6.len() as u32).sum()
            };
            let num_routes: u32 = if is_v4 {
                routes::read_ipv4_routes(&ifaces, true)?.len() as u32
            } else {
                routes::read_ipv6_routes(&ifaces, true)?.len() as u32
            };
            let cmpt_id: u32 = 1;
            let rw = NsiIpCmptRw {
                not_forwarding: 1,
                unk: 0,
                default_ttl: if is_v4 {
                    super::iphlpapi::admin::ipv4_default_ttl().unwrap_or(64).into()
                } else {
                    64
                },
                unk2: 0,
            };
            let dyn_s = NsiIpCmptDynamic {
                num_ifs: ifaces.len() as u32,
                num_routes,
                unk: 0,
                num_addrs,
            };
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: vec![TableRow {
                    key: cmpt_id.to_le_bytes().to_vec(),
                    rw: struct_to_bytes(&rw),
                    dynamic: struct_to_bytes(&dyn_s),
                    static_data: Vec::new(),
                }],
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_ICMPSTATS_TABLE)
        | (NsiModuleKind::Ipv6, NSI_IP_ICMPSTATS_TABLE) => {
            query.check(0, &[], ICMP_DYN_SIZES, &[])?;
            let dyn_s = stats::icmp(module == NsiModuleKind::Ipv4)?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: vec![TableRow {
                    key: Vec::new(),
                    rw: Vec::new(),
                    dynamic: struct_to_bytes(&dyn_s),
                    static_data: Vec::new(),
                }],
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_IPSTATS_TABLE)
        | (NsiModuleKind::Ipv6, NSI_IP_IPSTATS_TABLE) => {
            query.check(0, &[], IPSTATS_DYN_SIZES, IPSTATS_STAT_SIZES)?;
            let (dyn_s, stat_s) = stats::ip(module == NsiModuleKind::Ipv4)?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: vec![TableRow {
                    key: Vec::new(),
                    rw: Vec::new(),
                    dynamic: struct_to_bytes(&dyn_s),
                    static_data: struct_to_bytes(&stat_s),
                }],
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_INTERFACE_TABLE)
        | (NsiModuleKind::Ipv6, NSI_IP_INTERFACE_TABLE) => {
            query.check(size_of::<u64>(), IP_IF_RW_SIZES, IP_IF_DYN_SIZES, IP_IF_STAT_SIZES)?;
            let ifaces = try_enumerate_host_interfaces()?;
            let rows = ifaces
                .iter()
                .map(|iface| {
                    let mut zone_indices = [0u32; SCOPE_LEVEL_COUNT];
                    zone_indices[0] = iface.index;
                    zone_indices[1] = iface.index;
                    zone_indices[2] = iface.index;
                    let rw = NsiIpInterfaceRw {
                        router_discovery_behaviour: ROUTER_DISCOVERY_DHCP,
                        metric: iface.metric(),
                        base_reachable_time: 30_000,
                        retransmit_time: 1_000,
                        path_mtu_discovery_timeout: 600_000,
                        dad_transmits: if module == NsiModuleKind::Ipv6 { 1 } else { 3 },
                        link_local_address_behavior: LINK_LOCAL_DELAYED,
                        link_local_address_timeout: 0,
                        zone_indices,
                        mtu: iface.mtu,
                        site_prefix_len: 0,
                        ..Default::default()
                    };
                    let dyn_s = NsiIpInterfaceDynamic {
                        if_index: iface.index,
                        reachable_time: 30_000,
                        connected: u32::from(iface.connected()),
                        ..Default::default()
                    };
                    let stat_s = NsiIpInterfaceStatic::default();
                    TableRow {
                        key: iface.luid().to_le_bytes().to_vec(),
                        rw: struct_to_bytes(&rw),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    }
                })
                .collect();
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_UNICAST_TABLE) => {
            query.check(
                size_of::<NsiIpv4UnicastKey>(),
                UNICAST_RW_SIZES,
                UNICAST_DYN_SIZES,
                UNICAST_STAT_SIZES,
            )?;
            let ifaces = try_enumerate_host_interfaces()?;
            let mut rows = Vec::new();
            for iface in &ifaces {
                for v4 in &iface.ipv4 {
                    let key = NsiIpv4UnicastKey {
                        luid: iface.luid(),
                        addr: v4.addr,
                        pad: 0,
                    };
                    let rw = NsiIpUnicastRw {
                        preferred_lifetime: u32::MAX,
                        valid_lifetime: u32::MAX,
                        prefix_origin: if iface.is_loopback() {
                            IP_PREFIX_ORIGIN_WELL_KNOWN
                        } else {
                            IP_PREFIX_ORIGIN_MANUAL
                        },
                        suffix_origin: if iface.is_loopback() {
                            IP_SUFFIX_ORIGIN_WELL_KNOWN
                        } else {
                            IP_SUFFIX_ORIGIN_MANUAL
                        },
                        on_link_prefix: v4.prefix_len as u32,
                        unk: [0, 0],
                    };
                    let dyn_s = NsiIpUnicastDynamic {
                        scope_id: 0,
                        dad_state: IP_DAD_STATE_PREFERRED,
                    };
                    let stat_s = NsiIpUnicastStatic { creation_time: 0 };
                    rows.push(TableRow {
                        key: struct_to_bytes(&key),
                        rw: struct_to_bytes(&rw),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    });
                }
            }
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv6, NSI_IP_UNICAST_TABLE) => {
            query.check(
                size_of::<NsiIpv6UnicastKey>(),
                UNICAST_RW_SIZES,
                UNICAST_DYN_SIZES,
                UNICAST_STAT_SIZES,
            )?;
            let ifaces = try_enumerate_host_interfaces()?;
            let mut rows = Vec::new();
            for iface in &ifaces {
                for v6 in &iface.ipv6 {
                    let key = NsiIpv6UnicastKey {
                        luid: iface.luid(),
                        addr: v6.addr,
                    };
                    let is_ll = v6.addr[0] == 0xFE && (v6.addr[1] & 0xC0) == 0x80;
                    let rw = NsiIpUnicastRw {
                        preferred_lifetime: u32::MAX,
                        valid_lifetime: u32::MAX,
                        prefix_origin: if iface.is_loopback() || is_ll {
                            IP_PREFIX_ORIGIN_WELL_KNOWN
                        } else {
                            IP_PREFIX_ORIGIN_MANUAL
                        },
                        suffix_origin: if iface.is_loopback() || is_ll {
                            IP_SUFFIX_ORIGIN_WELL_KNOWN
                        } else {
                            IP_SUFFIX_ORIGIN_MANUAL
                        },
                        on_link_prefix: v6.prefix_len as u32,
                        unk: [0, 0],
                    };
                    let dyn_s = NsiIpUnicastDynamic {
                        scope_id: v6.scope_id,
                        dad_state: IP_DAD_STATE_PREFERRED,
                    };
                    let stat_s = NsiIpUnicastStatic { creation_time: 0 };
                    rows.push(TableRow {
                        key: struct_to_bytes(&key),
                        rw: struct_to_bytes(&rw),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    });
                }
            }
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_NEIGHBOUR_TABLE) => {
            query.check(size_of::<NsiIpv4NeighbourKey>(), NEIGH_RW_SIZES, NEIGH_DYN_SIZES, &[])?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: neighbours::snapshot(DARWIN_AF_INET)?,
            })
        }
        (NsiModuleKind::Ipv6, NSI_IP_NEIGHBOUR_TABLE) => {
            query.check(size_of::<NsiIpv6NeighbourKey>(), NEIGH_RW_SIZES, NEIGH_DYN_SIZES, &[])?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: neighbours::snapshot(DARWIN_AF_INET6)?,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE) => {
            query.check(size_of::<NsiIpv4ForwardKey>(), FWD_RW_SIZES, FWD_V4_DYN_SIZES, FWD_STAT_SIZES)?;
            let ifaces = try_enumerate_host_interfaces()?;
            let routes = routes::read_ipv4_routes(&ifaces, true)?;
            let rows = routes
                .iter()
                .map(|r| {
                    let key = NsiIpv4ForwardKey {
                        unk: 0,
                        prefix: r.prefix,
                        prefix_len: r.prefix_len,
                        unk2: [0; 3],
                        unk3: [0; 3],
                        luid: r.luid,
                        luid2: r.luid,
                        next_hop: r.next_hop,
                        pad: 0,
                    };
                    let rw = NsiIpForwardRw {
                        site_prefix_len: 0,
                        valid_lifetime: u32::MAX,
                        preferred_lifetime: u32::MAX,
                        metric: r.metric,
                        protocol: if r.is_gateway {
                            MIB_IPPROTO_NETMGMT
                        } else {
                            MIB_IPPROTO_LOCAL
                        },
                        loopback: u8::from(r.is_loopback),
                        autoconf: 1,
                        publish: 0,
                        immortal: 1,
                        unk: [0; 4],
                        unk2: 0,
                    };
                    let dyn_s = NsiIpv4ForwardDynamic {
                        age: 0,
                        unk: [0; 3],
                        addr2: r.prefix,
                    };
                    let stat_s = NsiIpForwardStatic {
                        origin: if r.is_gateway {
                            NLRO_MANUAL
                        } else {
                            NLRO_WELL_KNOWN
                        },
                        if_index: r.if_index,
                    };
                    TableRow {
                        key: struct_to_bytes(&key),
                        rw: struct_to_bytes(&rw),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    }
                })
                .collect();
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv6, NSI_IP_FORWARD_TABLE) => {
            query.check(size_of::<NsiIpv6ForwardKey>(), FWD_RW_SIZES, FWD_V6_DYN_SIZES, FWD_STAT_SIZES)?;
            let ifaces = try_enumerate_host_interfaces()?;
            let routes = routes::read_ipv6_routes(&ifaces, true)?;
            let rows = routes
                .iter()
                .map(|r| {
                    let key = NsiIpv6ForwardKey {
                        unk: 0,
                        prefix: r.prefix,
                        prefix_len: r.prefix_len,
                        unk2: [0; 3],
                        unk3: [0; 3],
                        pad: 0,
                        luid: r.luid,
                        luid2: r.luid,
                        next_hop: r.next_hop,
                    };
                    let rw = NsiIpForwardRw {
                        site_prefix_len: 0,
                        valid_lifetime: u32::MAX,
                        preferred_lifetime: u32::MAX,
                        metric: r.metric,
                        protocol: if r.is_gateway {
                            MIB_IPPROTO_NETMGMT
                        } else {
                            MIB_IPPROTO_LOCAL
                        },
                        loopback: u8::from(r.is_loopback),
                        autoconf: 1,
                        publish: 0,
                        immortal: 1,
                        unk: [0; 4],
                        unk2: 0,
                    };
                    let dyn_s = NsiIpv6ForwardDynamic {
                        age: 0,
                        unk: [0; 3],
                        addr2: r.prefix,
                    };
                    let stat_s = NsiIpForwardStatic {
                        origin: if r.is_gateway {
                            NLRO_MANUAL
                        } else {
                            NLRO_WELL_KNOWN
                        },
                        if_index: r.if_index,
                    };
                    TableRow {
                        key: struct_to_bytes(&key),
                        rw: struct_to_bytes(&rw),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    }
                })
                .collect();
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Tcp, NSI_TCP_STATS_TABLE) => {
            query.check(size_of::<u16>(), &[], TCP_STATS_DYN_SIZES, TCP_STATS_STAT_SIZES)?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: stats::tcp()?,
            })
        }
        (NsiModuleKind::Tcp, NSI_TCP_ALL_TABLE | NSI_TCP_ESTAB_TABLE | NSI_TCP_LISTEN_TABLE) => {
            query.check(size_of::<NsiTcpConnKey>(), &[], TCP_CONN_DYN_SIZES, TCP_CONN_STAT_SIZES)?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: endpoints::tcp(table)?,
            })
        }
        (NsiModuleKind::Udp, NSI_UDP_STATS_TABLE) => {
            query.check(size_of::<u16>(), &[], UDP_STATS_DYN_SIZES, &[])?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: stats::udp()?,
            })
        }
        (NsiModuleKind::Udp, NSI_UDP_ENDPOINT_TABLE) => {
            query.check(size_of::<NsiUdpEndpointKey>(), &[], &[], UDP_EP_STAT_SIZES)?;
            Ok(TableSpec {
                not_found_err: ERROR_NOT_FOUND,
                rows: endpoints::udp()?,
            })
        }
        _ => Err(ERROR_NOT_SUPPORTED),
    }
}

unsafe fn write_slice_padded(dst: *mut u8, req_size: usize, src: &[u8]) {
    let copy_len = req_size.min(src.len());
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(src.as_ptr(), dst, copy_len);
    }
    if req_size > copy_len {
        std::ptr::write_bytes(dst.add(copy_len), 0, req_size - copy_len);
    }
}

// ---------------------------------------------------------------------------
// Exported NSI APIs (nsi.spec / wine/nsi.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NsiEnumerateObjectsAllParametersEx(
    params: *mut NsiEnumerateAllEx,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let p = std::ptr::read_unaligned(params);
    let columns = [p.key_data, p.rw_data, p.dynamic_data, p.static_data];
    let widths = [p.key_size, p.rw_size, p.dynamic_size, p.static_size].map(|n| n as usize);
    if columns.iter().zip(widths).any(|(column, n)| n > 0 && column.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let spec = match query_table(p.module, p.table, Query::Enumerate(widths)) {
        Ok(spec) => spec,
        Err(status) => return status,
    };
    let total = spec.rows.len();
    let count = if widths == [0; 4] { total } else { total.min(p.count) };
    if widths != [0; 4] {
        copy_rows(&spec.rows[..count], columns, widths);
    }
    // Only the output count is modified, including on a partial copy.
    std::ptr::addr_of_mut!((*params).count).write_unaligned(count);
    if count < total {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiEnumerateObjectsAllParameters(
    unk: DWORD,
    unk2: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key_data: *mut c_void,
    key_size: DWORD,
    rw_data: *mut c_void,
    rw_size: DWORD,
    dynamic_data: *mut c_void,
    dynamic_size: DWORD,
    static_data: *mut c_void,
    static_size: DWORD,
    count: *mut DWORD,
) -> DWORD {
    if count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut params = NsiEnumerateAllEx {
        unknown: [std::ptr::null_mut(); 2],
        module,
        table: table as usize,
        first_arg: unk,
        second_arg: unk2,
        key_data,
        key_size,
        rw_data,
        rw_size,
        dynamic_data,
        dynamic_size,
        static_data,
        static_size,
        count: std::ptr::read_unaligned(count) as usize,
    };
    let err = NsiEnumerateObjectsAllParametersEx(&mut params);
    std::ptr::write_unaligned(count, params.count as DWORD);
    err
}

// Every requested column must have a distinct writable pointer slot.
// Otherwise publishing the second allocation could destroy the only copy
// of the first pointer, leaving the caller unable to pass it to NsiFreeTable.
fn distinct_allocation_outputs(
    count: *mut DWORD,
    outputs: [*mut *mut c_void; 4],
    widths: [usize; 4],
) -> bool {
    let mut spans = [(0usize, 0usize); 5];
    for i in 0..5 {
        let (start, len) = if i == 0 {
            (count as usize, size_of::<DWORD>())
        } else if widths[i - 1] == 0 {
            continue;
        } else {
            (outputs[i - 1] as usize, size_of::<LPVOID>())
        };
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if start == 0 || spans[..i].iter().any(|&(a, b)| a < end && start < b) {
            return false;
        }
        spans[i] = (start, end);
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiAllocateAndGetTable(
    _unk: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key_data: *mut *mut c_void,
    key_size: DWORD,
    rw_data: *mut *mut c_void,
    rw_size: DWORD,
    dynamic_data: *mut *mut c_void,
    dynamic_size: DWORD,
    static_data: *mut *mut c_void,
    static_size: DWORD,
    count: *mut DWORD,
    _unk2: DWORD,
) -> DWORD {
    let outputs = [key_data, rw_data, dynamic_data, static_data];
    let widths = [key_size, rw_size, dynamic_size, static_size].map(|n| n as usize);
    if !distinct_allocation_outputs(count, outputs, widths) {
        return ERROR_INVALID_PARAMETER;
    }
    let spec = match query_table(module, table as usize, Query::Enumerate(widths)) {
        Ok(spec) => spec,
        Err(status) => return status,
    };
    // One snapshot provides the exact lengths and the values. This avoids
    // racing a second enumeration when a table grows during allocation.
    let Ok(total) = DWORD::try_from(spec.rows.len()) else {
        return ERROR_OUTOFMEMORY;
    };
    let mut data = [std::ptr::null_mut(); 4];
    for (i, width) in widths.into_iter().enumerate() {
        if width > 0 {
            let Some(bytes) = width.checked_mul(spec.rows.len().max(1)) else {
                NsiFreeTable(data[0], data[1], data[2], data[3]);
                return ERROR_OUTOFMEMORY;
            };
            data[i] = crate::heap::alloc(bytes, true);
            if data[i].is_null() {
                NsiFreeTable(data[0], data[1], data[2], data[3]);
                return ERROR_OUTOFMEMORY;
            }
        }
    }
    copy_rows(&spec.rows, data, widths);
    for i in 0..4 {
        if widths[i] > 0 {
            outputs[i].write_unaligned(data[i]);
        }
    }
    count.write_unaligned(total);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NsiFreeTable(
    key_data: *mut c_void,
    rw_data: *mut c_void,
    dynamic_data: *mut c_void,
    static_data: *mut c_void,
) {
    let columns = [key_data, rw_data, dynamic_data, static_data];
    for (i, ptr) in columns.into_iter().enumerate() {
        if !ptr.is_null() && !columns[..i].contains(&ptr) {
            crate::heap::free(ptr);
        }
    }
}

pub unsafe extern "win64" fn NsiGetAllParametersEx(
    params: *mut NsiGetAllParametersEx,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let p = std::ptr::read_unaligned(params);
    let widths = [p.key_size, p.rw_size, p.dynamic_size, p.static_size].map(|n| n as usize);
    let columns = [std::ptr::null_mut(), p.rw_data, p.dynamic_data, p.static_data];
    let output_widths = [0, widths[1], widths[2], widths[3]];
    if (widths[0] > 0 && p.key.is_null())
        || columns.iter().zip(output_widths).any(|(column, n)| n > 0 && column.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let spec = match query_table(p.module, p.table, Query::Row(widths)) {
        Ok(spec) => spec,
        Err(status) => return status,
    };
    let row = match spec.row(p.key, widths[0]) {
        Ok(row) => row,
        Err(status) => return status,
    };
    copy_rows(std::slice::from_ref(row), columns, output_widths);
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiGetAllParameters(
    unk: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key: *const c_void,
    key_size: DWORD,
    rw_data: *mut c_void,
    rw_size: DWORD,
    dynamic_data: *mut c_void,
    dynamic_size: DWORD,
    static_data: *mut c_void,
    static_size: DWORD,
) -> DWORD {
    let mut params = NsiGetAllParametersEx {
        unknown: [std::ptr::null_mut(); 2],
        module,
        table: table as usize,
        first_arg: unk,
        unknown2: 0,
        key,
        key_size,
        rw_data,
        rw_size,
        dynamic_data,
        dynamic_size,
        static_data,
        static_size,
    };
    NsiGetAllParametersEx(&mut params)
}

pub unsafe extern "win64" fn NsiGetParameterEx(params: *mut NsiGetParameterEx) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let p = std::ptr::read_unaligned(params);
    if p.data.is_null() || p.data_size == 0 || (p.key_size > 0 && p.key.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(end) = p.data_offset.checked_add(p.data_size) else {
        return ERROR_INVALID_PARAMETER;
    };
    let query = Query::Field {
        key_size: p.key_size as usize,
        kind: p.param_type,
        end: end as usize,
    };
    let spec = match query_table(p.module, p.table, query) {
        Ok(spec) => spec,
        Err(status) => return status,
    };
    let row = match spec.row(p.key, p.key_size as usize) {
        Ok(row) => row,
        Err(status) => return status,
    };
    let src: &[u8] = match p.param_type as DWORD {
        NSI_PARAM_TYPE_RW => &row.rw,
        NSI_PARAM_TYPE_DYNAMIC => &row.dynamic,
        NSI_PARAM_TYPE_STATIC => &row.static_data,
        _ => return ERROR_INVALID_PARAMETER,
    };

    let Some(bytes) = src.get(p.data_offset as usize..end as usize) else {
        return ERROR_INVALID_PARAMETER;
    };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.data.cast::<u8>(), bytes.len());
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiGetParameter(
    unk: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key: *const c_void,
    key_size: DWORD,
    param_type: DWORD,
    data: *mut c_void,
    data_size: DWORD,
    data_offset: DWORD,
) -> DWORD {
    let mut params = NsiGetParameterEx {
        unknown: [std::ptr::null_mut(); 2],
        module,
        table: table as usize,
        first_arg: unk,
        unknown2: 0,
        key,
        key_size,
        param_type: param_type as usize,
        data,
        data_size,
        data_offset,
    };
    NsiGetParameterEx(&mut params)
}

pub unsafe extern "win64" fn NsiRequestChangeNotificationEx(
    params: *mut NsiRequestChangeNotificationEx,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let p = std::ptr::read_unaligned(params);
    if p.module.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mod_id = std::ptr::read_unaligned(p.module);
    let Some(module) = identify_module(&mod_id) else {
        return ERROR_NOT_SUPPORTED;
    };
    notify::request(module, p.table, p.ovr, p.handle)
}

pub unsafe extern "win64" fn NsiRequestChangeNotification(
    unk: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    ovr: LPVOID,
    handle: *mut HANDLE,
) -> DWORD {
    let mut params = NsiRequestChangeNotificationEx {
        unk,
        module,
        table: table as usize,
        ovr,
        handle,
    };
    NsiRequestChangeNotificationEx(&mut params)
}

pub unsafe extern "win64" fn NsiCancelChangeNotification(ovr: LPVOID) -> DWORD {
    notify::cancel(ovr)
}

pub unsafe extern "win64" fn NsiSetAllParametersEx(
    params: *mut NsiSetAllParametersEx,
) -> DWORD {
    set::set_all_ex(params.cast_const())
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiSetAllParameters(
    store: DWORD,
    action: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key: *const c_void,
    key_size: DWORD,
    rw_data: *const c_void,
    rw_size: DWORD,
) -> DWORD {
    let mut params = NsiSetAllParametersEx {
        unknown: [std::ptr::null_mut(); 2],
        module,
        table: table as usize,
        store,
        action,
        key,
        key_size,
        rw_data,
        rw_size,
    };
    NsiSetAllParametersEx(&mut params)
}

pub unsafe extern "win64" fn NsiSetParameterEx(params: *mut NsiSetParameterEx) -> DWORD {
    set::set_param_ex(params.cast_const())
}

// DataSize and DataOffset are adjacent DWORDs in stack slots nine and ten.
// Consume the full Win64 slot so Darwin ARM64 cannot pack them into one.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiSetParameter(
    store: DWORD,
    action: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key: *const c_void,
    key_size: DWORD,
    param_type: DWORD,
    data: *const c_void,
    data_size_slot: u64,
    data_offset: DWORD,
) -> DWORD {
    let mut params = NsiSetParameterEx {
        unknown: [std::ptr::null_mut(); 2],
        module,
        table: table as usize,
        store,
        action,
        key,
        key_size,
        param_type: param_type as usize,
        data,
        data_size: data_size_slot as DWORD,
        data_offset,
    };
    NsiSetParameterEx(&mut params)
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_list_digest_tracks_scoped_addresses_and_ignores_mask_only_changes() {
        assert_eq!(address_fingerprint(99), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(route_fingerprint(99), Err(ERROR_INVALID_PARAMETER));
        let mut key = ChangeKey {
            luid: make_luid(6, 7),
            index: 7,
            target: ChangeTarget::Address([192, 0, 2, 1].into(), 0),
        };
        let mut rows = ChangeSnapshot::from([(key, 12)]);
        let first = unicast_digest(&rows);
        rows.insert(key, 24);
        assert_eq!(unicast_digest(&rows), first);
        let addr = "fe80::2".parse().unwrap();
        key.target = ChangeTarget::Address(addr, 7);
        rows.insert(key, 64);
        let second = unicast_digest(&rows);
        assert_ne!(second, first);
        rows.remove(&key);
        key.target = ChangeTarget::Address(addr, 8);
        rows.insert(key, 64);
        assert_ne!(unicast_digest(&rows), second);
        rows.remove(&key);
        assert_eq!(unicast_digest(&rows), first);
    }

    #[test]
    fn nsi_struct_sizes_match_wine() {
        assert_eq!(size_of::<NpiModuleId>(), 24);
        assert_eq!(size_of::<NsiEnumerateAllEx>(), 112);
        assert_eq!(size_of::<NsiGetAllParametersEx>(), 104);
        assert_eq!(size_of::<NsiGetParameterEx>(), 80);
        assert_eq!(size_of::<NsiRequestChangeNotificationEx>(), 40);
        assert_eq!(size_of::<IfCountedString>(), 516);
        assert_eq!(size_of::<IfPhysicalAddress>(), 34);
        assert_eq!(offset_of!(NsiNdisIfinfoRw, name2), 572);
        assert_eq!(offset_of!(NsiNdisIfinfoRw, unk), 1088);
        assert_eq!(size_of::<NsiNdisIfinfoRw>(), 1092);
        assert_eq!(size_of::<NsiNdisIfinfoDynamic>(), 216);
        assert_eq!(offset_of!(NsiNdisIfinfoDynamic, _pad), 20);
        assert_eq!(offset_of!(NsiNdisIfinfoDynamic, xmit_speed), 24);
        assert_eq!(size_of::<NsiNdisIfinfoStatic>(), 600);
        assert_eq!(size_of::<NsiIpCmptRw>(), 16);
        assert_eq!(size_of::<NsiIpCmptDynamic>(), 16);
        assert_eq!(size_of::<NsiIpInterfaceDynamic>(), 88);
        assert_eq!(offset_of!(NsiIpInterfaceDynamic, _pad), 33);
        assert_eq!(offset_of!(NsiIpInterfaceDynamic, unk3), 36);
        assert_eq!(size_of::<NsiIpv4UnicastKey>(), 16);
        assert_eq!(size_of::<NsiIpv6UnicastKey>(), 24);
        assert_eq!(size_of::<NsiIpUnicastRw>(), 28);
        assert_eq!(size_of::<NsiIpv4ForwardKey>(), 48);
        assert_eq!(size_of::<NsiIpv6ForwardKey>(), 72);
        assert_eq!(size_of::<NsiIpForwardRw>(), 32);
        assert_eq!(size_of::<NsiIpv4ForwardDynamic>(), 20);
        assert_eq!(size_of::<NsiIpv6ForwardDynamic>(), 32);
    }

    #[test]
    fn invalid_table_widths_and_wide_selectors_fail_before_allocation_or_host_reads() {
        use std::ptr::{null, null_mut};
        unsafe {
            let mut data = 0x1234usize as *mut c_void;
            let mut count = 0xabcdef01;
            assert_eq!(
                NsiAllocateAndGetTable(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_ICMPSTATS_TABLE,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    &mut data,
                    u32::MAX,
                    null_mut(),
                    0,
                    &mut count,
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((data as usize, count), (0x1234, 0xabcdef01));
            let mut output = [0xa5u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<c_void>();
            let mut single: NsiGetAllParametersEx = std::mem::zeroed();
            single.module = &NPI_MS_IPV4_MODULEID;
            single.table = NSI_IP_ICMPSTATS_TABLE as usize;
            single.dynamic_data = out;
            single.dynamic_size = 4;
            assert_eq!(NsiGetAllParametersEx(&mut single), ERROR_INVALID_PARAMETER);
            single.table |= 1usize << 32;
            single.dynamic_size = 0;
            assert_eq!(NsiGetAllParametersEx(&mut single), ERROR_INVALID_PARAMETER);
            let mut field: NsiGetParameterEx = std::mem::zeroed();
            field.module = &NPI_MS_IPV4_MODULEID;
            field.table = NSI_IP_ICMPSTATS_TABLE as usize;
            field.param_type = (1usize << 32) | NSI_PARAM_TYPE_DYNAMIC as usize;
            field.data = out;
            field.data_size = 4;
            assert_eq!(NsiGetParameterEx(&mut field), ERROR_INVALID_PARAMETER);
            field.param_type = NSI_PARAM_TYPE_DYNAMIC as usize;
            field.data_offset = size_of::<NsiIpIcmpstatsDynamic>() as DWORD - 1;
            assert_eq!(NsiGetParameterEx(&mut field), ERROR_INVALID_PARAMETER);
            field.data_offset = u32::MAX;
            assert_eq!(NsiGetParameterEx(&mut field), ERROR_INVALID_PARAMETER);
            assert_eq!(
                NsiGetAllParameters(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    null(),
                    0,
                    null_mut(),
                    0,
                    out,
                    4,
                    null_mut(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(output, [0xa5; 10]);
        }
    }

    #[test]
    fn allocation_rejects_overlapping_slots_and_accepts_adjacent_unaligned_columns() {
        unsafe {
            use std::ptr::null_mut;
            let mut bytes = [0xa5u8; 22];
            let base = bytes.as_mut_ptr().add(1);
            let key = base.cast::<LPVOID>();
            let rw = base.add(8).cast::<LPVOID>();
            let count = base.add(16).cast::<DWORD>();
            let allocate = |column, number| NsiAllocateAndGetTable(
                1, &NPI_MS_IPV4_MODULEID, NSI_IP_COMPARTMENT_TABLE,
                key, 4, column, 12, null_mut(), 0, null_mut(), 0, number, 0,
            );
            assert_eq!(allocate(key, count), ERROR_INVALID_PARAMETER);
            assert_eq!(allocate(base.add(7).cast(), count), ERROR_INVALID_PARAMETER);
            assert_eq!(allocate(rw, base.add(15).cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(allocate(usize::MAX as *mut LPVOID, count), ERROR_INVALID_PARAMETER);
            assert_eq!(bytes, [0xa5; 22]);
            assert_eq!(allocate(rw, count), ERROR_SUCCESS);
            let key_ptr = key.read_unaligned();
            let rw_ptr = rw.read_unaligned();
            assert_eq!(count.read_unaligned(), 1);
            assert!(!key_ptr.is_null() && !rw_ptr.is_null() && key_ptr != rw_ptr);
            assert_eq!(key_ptr.cast::<DWORD>().read_unaligned(), 1);
            assert_eq!((bytes[0], bytes[21]), (0xa5, 0xa5));
            NsiFreeTable(key_ptr, rw_ptr, null_mut(), null_mut());
        }
    }

    #[test]
    fn enumerate_ex_updates_only_the_unaligned_count_and_copies_valid_legacy_columns() {
        unsafe {
            let mut raw = [0xa5u8; size_of::<NsiEnumerateAllEx>() + 2];
            let params = raw.as_mut_ptr().add(1).cast::<NsiEnumerateAllEx>();
            let mut row = [0xa5u8; 14];
            let mut key = [0xa5u8; 6];
            let mut request: NsiEnumerateAllEx = std::mem::zeroed();
            request.module = &NPI_MS_IPV4_MODULEID;
            request.table = NSI_IP_COMPARTMENT_TABLE as usize | (1usize << 32);
            request.count = 5;
            request.key_data = key.as_mut_ptr().add(1).cast();
            request.key_size = 4;
            request.rw_data = row.as_mut_ptr().add(1).cast();
            request.rw_size = 12;
            params.write_unaligned(request);
            assert_eq!(
                NsiEnumerateObjectsAllParametersEx(params),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(params.read_unaligned().count, 5);
            assert_eq!((row, key), ([0xa5; 14], [0xa5; 6]));
            request.table = NSI_IP_COMPARTMENT_TABLE as usize;
            params.write_unaligned(request);
            assert_eq!(NsiEnumerateObjectsAllParametersEx(params), ERROR_SUCCESS);
            let final_params = params.read_unaligned();
            assert_eq!(final_params.count, 1);
            assert_eq!(final_params.rw_data, request.rw_data);
            assert_eq!(final_params.rw_size, 12);
            assert_eq!(request.key_data.cast::<u32>().read_unaligned(), 1);
            let ttl = request.rw_data.cast::<u32>().add(2).read_unaligned();
            let mut field = [0xa5u8; 6];
            assert_eq!(
                NsiGetParameter(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    request.key_data,
                    4,
                    NSI_PARAM_TYPE_RW,
                    field.as_mut_ptr().add(1).cast(),
                    4,
                    offset_of!(NsiIpCmptRw, default_ttl) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(field.as_ptr().add(1).cast::<u32>().read_unaligned(), ttl);
            assert!(ttl > 0);
            assert_eq!(
                [
                    raw[0],
                    raw[raw.len() - 1],
                    key[0],
                    key[5],
                    row[0],
                    row[13],
                    field[0],
                    field[5]
                ],
                [0xa5; 8]
            );
        }
    }

    #[test]
    fn ndis_ifinfo_allocate_enum_get_and_index_luid() {
        unsafe {
            let mut luid_tbl: *mut c_void = std::ptr::null_mut();
            let mut rw_tbl: *mut c_void = std::ptr::null_mut();
            let mut dyn_tbl: *mut c_void = std::ptr::null_mut();
            let mut stat_tbl: *mut c_void = std::ptr::null_mut();
            let mut count: DWORD = 0;

            let err = NsiAllocateAndGetTable(
                1,
                &NPI_MS_NDIS_MODULEID,
                NSI_NDIS_IFINFO_TABLE,
                &mut luid_tbl,
                size_of::<u64>() as DWORD,
                &mut rw_tbl,
                size_of::<NsiNdisIfinfoRw>() as DWORD,
                &mut dyn_tbl,
                size_of::<NsiNdisIfinfoDynamic>() as DWORD,
                &mut stat_tbl,
                size_of::<NsiNdisIfinfoStatic>() as DWORD,
                &mut count,
                0,
            );
            assert_eq!(err, ERROR_SUCCESS);
            assert!(count > 0, "host should have at least loopback interface");
            assert!(!luid_tbl.is_null());
            assert!(!rw_tbl.is_null());
            assert!(!dyn_tbl.is_null());
            assert!(!stat_tbl.is_null());

            let first_luid = std::ptr::read_unaligned(luid_tbl as *const u64);
            let first_rw = std::ptr::read_unaligned(rw_tbl as *const NsiNdisIfinfoRw);
            let first_stat = std::ptr::read_unaligned(stat_tbl as *const NsiNdisIfinfoStatic);
            assert_ne!(first_stat.if_index, 0);

            // NsiGetAllParameters for first LUID matches table row
            let mut get_rw = std::mem::zeroed::<NsiNdisIfinfoRw>();
            let mut get_dyn = NsiNdisIfinfoDynamic::default();
            let mut get_stat = std::mem::zeroed::<NsiNdisIfinfoStatic>();
            assert_eq!(
                NsiGetAllParameters(
                    1,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    (&first_luid as *const u64).cast(),
                    size_of::<u64>() as DWORD,
                    (&mut get_rw as *mut NsiNdisIfinfoRw).cast(),
                    size_of::<NsiNdisIfinfoRw>() as DWORD,
                    (&mut get_dyn as *mut NsiNdisIfinfoDynamic).cast(),
                    size_of::<NsiNdisIfinfoDynamic>() as DWORD,
                    (&mut get_stat as *mut NsiNdisIfinfoStatic).cast(),
                    size_of::<NsiNdisIfinfoStatic>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(get_rw.alias.length, first_rw.alias.length);
            assert_eq!(get_stat.if_index, first_stat.if_index);
            assert_eq!(get_stat.if_guid, first_stat.if_guid);

            // NsiGetParameter reads individual fields by offset
            let mut alias = IfCountedString::default();
            assert_eq!(
                NsiGetParameter(
                    1,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    (&first_luid as *const u64).cast(),
                    size_of::<u64>() as DWORD,
                    NSI_PARAM_TYPE_RW,
                    (&mut alias as *mut IfCountedString).cast(),
                    size_of::<IfCountedString>() as DWORD,
                    offset_of!(NsiNdisIfinfoRw, alias) as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(alias.length, first_rw.alias.length);

            let mut idx_out: u32 = 0;
            assert_eq!(
                NsiGetParameter(
                    1,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    (&first_luid as *const u64).cast(),
                    size_of::<u64>() as DWORD,
                    NSI_PARAM_TYPE_STATIC,
                    (&mut idx_out as *mut u32).cast(),
                    size_of::<u32>() as DWORD,
                    offset_of!(NsiNdisIfinfoStatic, if_index) as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(idx_out, first_stat.if_index);

            // NSI_NDIS_INDEX_LUID_TABLE maps if_index -> NET_LUID
            let mut luid_out: u64 = 0;
            assert_eq!(
                NsiGetParameter(
                    1,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_INDEX_LUID_TABLE,
                    (&first_stat.if_index as *const u32).cast(),
                    size_of::<u32>() as DWORD,
                    NSI_PARAM_TYPE_STATIC,
                    (&mut luid_out as *mut u64).cast(),
                    size_of::<u64>() as DWORD,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(luid_out, first_luid);

            // Count-only query and ERROR_MORE_DATA partial buffer check
            let mut probe_count: DWORD = 0;
            assert_eq!(
                NsiEnumerateObjectsAllParameters(
                    1,
                    1,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut probe_count,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(probe_count, count);

            if count > 1 {
                let mut short_count = count - 1;
                let mut short_keys = vec![0u64; short_count as usize];
                assert_eq!(
                    NsiEnumerateObjectsAllParameters(
                        1,
                        1,
                        &NPI_MS_NDIS_MODULEID,
                        NSI_NDIS_IFINFO_TABLE,
                        short_keys.as_mut_ptr().cast(),
                        size_of::<u64>() as DWORD,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        0,
                        &mut short_count,
                    ),
                    ERROR_MORE_DATA
                );
                assert_eq!(short_count, count - 1);
                assert_eq!(short_keys[0], first_luid);
            }

            // Missing LUID returns ERROR_FILE_NOT_FOUND
            let bad_luid: u64 = 0xDEAD_BEEF_CAFE_BABE;
            assert_eq!(
                NsiGetAllParameters(
                    1,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    (&bad_luid as *const u64).cast(),
                    size_of::<u64>() as DWORD,
                    (&mut get_rw as *mut NsiNdisIfinfoRw).cast(),
                    offset_of!(NsiNdisIfinfoRw, name2) as DWORD,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                ),
                ERROR_FILE_NOT_FOUND
            );

            NsiFreeTable(luid_tbl, rw_tbl, dyn_tbl, stat_tbl);
        }
    }

    #[test]
    fn ipv4_ipv6_unicast_forward_compartment_and_notifications() {
        unsafe {
            // IPv4 compartment table
            let cmpt_id: u32 = 1;
            let mut cmpt_rw = NsiIpCmptRw::default();
            let mut cmpt_dyn = NsiIpCmptDynamic::default();
            assert_eq!(
                NsiGetAllParameters(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_id as *const u32).cast(),
                    size_of::<u32>() as DWORD,
                    (&mut cmpt_rw as *mut NsiIpCmptRw).cast(),
                    size_of::<NsiIpCmptRw>() as DWORD,
                    (&mut cmpt_dyn as *mut NsiIpCmptDynamic).cast(),
                    size_of::<NsiIpCmptDynamic>() as DWORD,
                    std::ptr::null_mut(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert!(cmpt_rw.default_ttl > 0);
            assert!(cmpt_dyn.num_ifs > 0);
            assert!(cmpt_dyn.num_addrs > 0);

            // IPv4 unicast table should contain 127.0.0.1
            let mut keys: *mut c_void = std::ptr::null_mut();
            let mut rws: *mut c_void = std::ptr::null_mut();
            let mut count: DWORD = 0;
            assert_eq!(
                NsiAllocateAndGetTable(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    &mut keys,
                    size_of::<NsiIpv4UnicastKey>() as DWORD,
                    &mut rws,
                    size_of::<NsiIpUnicastRw>() as DWORD,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut count,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert!(count > 0);
            let mut found_loopback = false;
            for i in 0..count as usize {
                let k = std::ptr::read_unaligned((keys as *const NsiIpv4UnicastKey).add(i));
                if k.addr == [127, 0, 0, 1] {
                    found_loopback = true;
                }
            }
            assert!(found_loopback, "expected 127.0.0.1 in IPv4 unicast table");
            NsiFreeTable(keys, rws, std::ptr::null_mut(), std::ptr::null_mut());

            // IPv4 forward table succeeds and populates routes
            let mut fkeys: *mut c_void = std::ptr::null_mut();
            let mut fdyn: *mut c_void = std::ptr::null_mut();
            let mut fcount: DWORD = 0;
            assert_eq!(
                NsiAllocateAndGetTable(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    &mut fkeys,
                    size_of::<NsiIpv4ForwardKey>() as DWORD,
                    std::ptr::null_mut(),
                    0,
                    &mut fdyn,
                    size_of::<NsiIpv4ForwardDynamic>() as DWORD,
                    std::ptr::null_mut(),
                    0,
                    &mut fcount,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert!(fcount > 0);
            NsiFreeTable(fkeys, std::ptr::null_mut(), fdyn, std::ptr::null_mut());

            // IPv6 interface table succeeds
            let mut v6_count: DWORD = 0;
            assert_eq!(
                NsiEnumerateObjectsAllParameters(
                    1,
                    1,
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_INTERFACE_TABLE,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut v6_count,
                ),
                ERROR_SUCCESS
            );
            assert!(v6_count > 0);

            // Change notification request + cancel
            let mut fake_ovr = [0u8; 32];
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NsiRequestChangeNotification(
                    0,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    fake_ovr.as_mut_ptr().cast(),
                    &mut h,
                ),
                ERROR_IO_PENDING
            );
            assert!(!h.is_null());
            assert_eq!(NsiCancelChangeNotification(fake_ovr.as_mut_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(NsiCancelChangeNotification(fake_ovr.as_mut_ptr().cast()), ERROR_NOT_FOUND);
        }
    }
}
