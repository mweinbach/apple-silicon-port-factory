// Ported from Wine 11.23 dlls/nsi/ and dlls/nsiproxy.sys/ (LGPL-2.1-or-later)
//! `nsi.dll`: Network Store Interface (NSI) table queries backing Windows NDIS,
//! IPv4, IPv6, TCP, and UDP enumeration/parameter lookups on top of POSIX
//! `getifaddrs()` and Darwin `PF_ROUTE` `sysctl()` routing tables.

use crate::types::{DWORD, GUID, HANDLE, LPVOID, WORD};
use std::collections::BTreeSet;
use std::ffi::{c_void, CStr};
use std::mem::{offset_of, size_of};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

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
const IF_TYPE_OTHER: u32 = 1;
const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_IEEE80211: u32 = 71;

// Admin / oper / media / access / connection enums (ifdef.h)
const NET_IF_ADMIN_STATUS_UP: u32 = 1;
const NET_IF_ADMIN_STATUS_DOWN: u32 = 2;
const NET_IF_OPER_STATUS_UP: u32 = 1;
const NET_IF_OPER_STATUS_DOWN: u32 = 2;
const MEDIA_CONNECT_STATE_CONNECTED: u32 = 1;
const MEDIA_CONNECT_STATE_DISCONNECTED: u32 = 2;
const NET_IF_ACCESS_LOOPBACK: u32 = 1;
const NET_IF_ACCESS_BROADCAST: u32 = 2;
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
#[derive(Clone, Copy)]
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

#[derive(Clone)]
struct HostV4Addr {
    addr: [u8; 4],
    mask: [u8; 4],
    prefix_len: u8,
}

#[derive(Clone)]
struct HostV6Addr {
    addr: [u8; 16],
    scope_id: u32,
    prefix_len: u8,
}

#[derive(Clone)]
struct HostIface {
    name: String,
    index: u32,
    luid: u64,
    if_guid: GUID,
    network_guid: GUID,
    flags: u32,
    mac: [u8; IF_MAX_PHYS_ADDRESS_LENGTH],
    mac_len: usize,
    if_type: u32,
    mtu: u32,
    ipv4: Vec<HostV4Addr>,
    ipv6: Vec<HostV6Addr>,
}

impl HostIface {
    fn is_up(&self) -> bool {
        (self.flags & (libc::IFF_UP as u32)) != 0
    }

    fn is_loopback(&self) -> bool {
        (self.flags & (libc::IFF_LOOPBACK as u32)) != 0 || self.if_type == IF_TYPE_SOFTWARE_LOOPBACK
    }
}

#[derive(Clone)]
struct HostV4Route {
    prefix: [u8; 4],
    prefix_len: u8,
    next_hop: [u8; 4],
    if_index: u32,
    luid: u64,
    is_gateway: bool,
    is_loopback: bool,
    metric: u32,
}

#[derive(Clone)]
struct HostV6Route {
    prefix: [u8; 16],
    prefix_len: u8,
    next_hop: [u8; 16],
    if_index: u32,
    luid: u64,
    is_gateway: bool,
    is_loopback: bool,
    metric: u32,
}

pub(super) fn make_luid(if_type: u32, if_index: u32) -> u64 {
    ((if_type as u64) << 48) | (((if_index as u64) & 0x00FF_FFFF) << 24)
}

// Share NSI identities with the corresponding IP Helper conversion APIs.
pub(super) fn if_guid(name: &str, index: u32) -> GUID {
    deterministic_guid(0x4946_4755, name, index)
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

fn enumerate_host_ifaces() -> Vec<HostIface> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 || head.is_null() {
        return Vec::new();
    }

    let mut ifaces: Vec<HostIface> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                let flags = ifa.ifa_flags;
                let pos = if let Some(p) = ifaces.iter().position(|x| x.name == name) {
                    ifaces[p].flags |= flags;
                    p
                } else {
                    let os_idx = libc::if_nametoindex(ifa.ifa_name);
                    let if_type = classify_if_type(flags, 0, 0);
                    let mtu = if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
                        16384
                    } else {
                        1500
                    };
                    ifaces.push(HostIface {
                        name: name.clone(),
                        index: os_idx,
                        luid: 0,
                        if_guid: GUID::new(0, 0, 0, [0; 8]),
                        network_guid: GUID::new(0, 0, 0, [0; 8]),
                        flags,
                        mac: [0u8; IF_MAX_PHYS_ADDRESS_LENGTH],
                        mac_len: 0,
                        if_type,
                        mtu,
                        ipv4: Vec::new(),
                        ipv6: Vec::new(),
                    });
                    ifaces.len() - 1
                };

                if !ifa.ifa_addr.is_null() {
                    let sa = ifa.ifa_addr as *const u8;
                    let sa_len = (*ifa.ifa_addr).sa_len as usize;
                    let family = (*ifa.ifa_addr).sa_family as i32;

                    if family == libc::AF_LINK && sa_len >= 8 {
                        let sdl_index = std::ptr::read_unaligned(sa.add(2) as *const u16) as u32;
                        let sdl_type = std::ptr::read_unaligned(sa.add(4));
                        let sdl_nlen = std::ptr::read_unaligned(sa.add(5)) as usize;
                        let sdl_alen = std::ptr::read_unaligned(sa.add(6)) as usize;
                        let iface = &mut ifaces[pos];
                        if iface.index == 0 && sdl_index != 0 {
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
                        iface.mtu = if iface.if_type == IF_TYPE_SOFTWARE_LOOPBACK {
                            16384
                        } else {
                            1500
                        };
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
                        ifaces[pos].ipv4.push(HostV4Addr {
                            addr,
                            mask,
                            prefix_len,
                        });
                    } else if family == libc::AF_INET6 && sa_len >= 24 {
                        let mut addr = [0u8; 16];
                        std::ptr::copy_nonoverlapping(sa.add(8), addr.as_mut_ptr(), 16);
                        let mut scope_id = if sa_len >= 28 {
                            std::ptr::read_unaligned(sa.add(24) as *const u32)
                        } else {
                            0
                        };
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
                        ifaces[pos].ipv6.push(HostV6Addr {
                            addr,
                            scope_id,
                            prefix_len,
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

    for (i, iface) in ifaces.iter_mut().enumerate() {
        if iface.index == 0 {
            iface.index = (i + 1) as u32;
        }
        iface.luid = make_luid(iface.if_type, iface.index);
        iface.if_guid = if_guid(&iface.name, iface.index);
        iface.network_guid = deterministic_guid(0x4E45_5447, &iface.name, iface.index);
    }
    ifaces
}

const DARWIN_RT_MSGHDR_LEN: usize = 92;
const DARWIN_RTM_VERSION: u8 = 5;
const DARWIN_RTF_UP: i32 = 0x1;
const DARWIN_RTF_GATEWAY: i32 = 0x2;
const DARWIN_RTF_HOST: i32 = 0x4;
const DARWIN_RTF_REJECT: i32 = 0x8;
const DARWIN_RTF_BLACKHOLE: i32 = 0x1000;
const DARWIN_RTF_WASCLONED: i32 = 0x2_0000;
const DARWIN_RTF_IFSCOPE: i32 = 0x100_0000;
const DARWIN_RTA_DST: i32 = 0x1;
const DARWIN_RTA_GATEWAY: i32 = 0x2;
const DARWIN_RTA_NETMASK: i32 = 0x4;
const DARWIN_AF_INET: u8 = 2;
const DARWIN_AF_LINK: u8 = 18;
const DARWIN_AF_INET6: u8 = 30;

fn darwin_sa_step(sa_len: u8) -> usize {
    let n = sa_len as usize;
    if n == 0 {
        4
    } else {
        (n + 3) & !3
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sysctl_rt_dump(af: libc::c_int) -> Option<Vec<u8>> {
    const CTL_NET: libc::c_int = 4;
    const PF_ROUTE: libc::c_int = 17;
    const NET_RT_DUMP: libc::c_int = 1;

    let mut mib: [libc::c_int; 6] = [CTL_NET, PF_ROUTE, 0, af, NET_RT_DUMP, 0];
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
        if rc != 0 || needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed.saturating_add(needed / 4).max(1024)];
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
            buf.truncate(actual);
            return Some(buf);
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
        if errno != libc::ENOMEM {
            return None;
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn sysctl_rt_dump(_af: libc::c_int) -> Option<Vec<u8>> {
    None
}

fn query_host_v4_routes(ifaces: &[HostIface]) -> Vec<HostV4Route> {
    let mut rows = Vec::new();
    if let Some(buf) = sysctl_rt_dump(DARWIN_AF_INET as libc::c_int) {
        let mut off = 0usize;
        while off + DARWIN_RT_MSGHDR_LEN <= buf.len() {
            let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
            if msglen < DARWIN_RT_MSGHDR_LEN || off + msglen > buf.len() {
                break;
            }
            let version = buf[off + 2];
            let if_index = u16::from_ne_bytes([buf[off + 4], buf[off + 5]]) as u32;
            let flags = i32::from_ne_bytes([buf[off + 8], buf[off + 9], buf[off + 10], buf[off + 11]]);
            let addrs = i32::from_ne_bytes([buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]]);
            let rec_start = off;
            let rec_end = off + msglen;
            off = rec_end;

            if version != DARWIN_RTM_VERSION
                || if_index == 0
                || (flags & DARWIN_RTF_UP) == 0
                || (flags & (DARWIN_RTF_REJECT | DARWIN_RTF_BLACKHOLE | DARWIN_RTF_WASCLONED | DARWIN_RTF_IFSCOPE)) != 0
            {
                continue;
            }
            let Some(iface) = ifaces.iter().find(|i| i.index == if_index) else {
                continue;
            };

            let mut p = rec_start + DARWIN_RT_MSGHDR_LEN;
            let mut sa_slices: [Option<&[u8]>; 8] = [None; 8];
            for (i, slot) in sa_slices.iter_mut().enumerate() {
                if (addrs & (1 << i)) != 0 {
                    if p >= rec_end {
                        break;
                    }
                    let sa_len = buf[p];
                    let step = darwin_sa_step(sa_len);
                    let avail_end = (p + (sa_len as usize).max(1)).min(rec_end);
                    *slot = Some(&buf[p..avail_end]);
                    p = p.saturating_add(step);
                }
            }
            let Some(dst_sa) = sa_slices[0] else { continue };
            if (addrs & DARWIN_RTA_DST) == 0 || dst_sa.len() < 8 || dst_sa[1] != DARWIN_AF_INET {
                continue;
            }
            let prefix = [dst_sa[4], dst_sa[5], dst_sa[6], dst_sa[7]];
            let mask = if (addrs & DARWIN_RTA_NETMASK) != 0 {
                if let Some(m_sa) = sa_slices[2] {
                    let raw_len = m_sa[0] as usize;
                    let mut m = [0u8; 4];
                    if raw_len > 4 {
                        let avail = (raw_len - 4).min(4).min(m_sa.len().saturating_sub(4));
                        if avail > 0 {
                            m[..avail].copy_from_slice(&m_sa[4..4 + avail]);
                        }
                    }
                    m
                } else {
                    continue;
                }
            } else if (flags & DARWIN_RTF_HOST) != 0 {
                [255, 255, 255, 255]
            } else if prefix == [0, 0, 0, 0] {
                [0, 0, 0, 0]
            } else {
                continue;
            };
            let prefix_len = u32::from_be_bytes(mask).leading_ones() as u8;
            let Some(gw_sa) = sa_slices[1] else { continue };
            if (addrs & DARWIN_RTA_GATEWAY) == 0 || gw_sa.len() < 2 {
                continue;
            }
            let is_gateway = (flags & DARWIN_RTF_GATEWAY) != 0;
            let next_hop = if gw_sa[1] == DARWIN_AF_INET && gw_sa.len() >= 8 {
                if is_gateway {
                    [gw_sa[4], gw_sa[5], gw_sa[6], gw_sa[7]]
                } else {
                    [0, 0, 0, 0]
                }
            } else if gw_sa[1] == DARWIN_AF_LINK && !is_gateway {
                [0, 0, 0, 0]
            } else {
                continue;
            };

            if !rows.iter().any(|r: &HostV4Route| {
                r.prefix == prefix
                    && r.prefix_len == prefix_len
                    && r.next_hop == next_hop
                    && r.if_index == if_index
            }) {
                rows.push(HostV4Route {
                    prefix,
                    prefix_len,
                    next_hop,
                    if_index,
                    luid: iface.luid,
                    is_gateway,
                    is_loopback: iface.is_loopback(),
                    metric: if iface.is_loopback() { 75 } else { 25 },
                });
            }
        }
    }
    if rows.is_empty() {
        // Portable fallback: synthesize on-link subnet routes from host interfaces.
        for iface in ifaces {
            for a in &iface.ipv4 {
                let net = u32::from_be_bytes(a.addr) & u32::from_be_bytes(a.mask);
                rows.push(HostV4Route {
                    prefix: net.to_be_bytes(),
                    prefix_len: a.prefix_len,
                    next_hop: [0, 0, 0, 0],
                    if_index: iface.index,
                    luid: iface.luid,
                    is_gateway: false,
                    is_loopback: iface.is_loopback(),
                    metric: if iface.is_loopback() { 75 } else { 25 },
                });
            }
        }
    }
    rows
}

fn query_host_v6_routes(ifaces: &[HostIface]) -> Vec<HostV6Route> {
    let mut rows = Vec::new();
    if let Some(buf) = sysctl_rt_dump(DARWIN_AF_INET6 as libc::c_int) {
        let mut off = 0usize;
        while off + DARWIN_RT_MSGHDR_LEN <= buf.len() {
            let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
            if msglen < DARWIN_RT_MSGHDR_LEN || off + msglen > buf.len() {
                break;
            }
            let version = buf[off + 2];
            let if_index = u16::from_ne_bytes([buf[off + 4], buf[off + 5]]) as u32;
            let flags = i32::from_ne_bytes([buf[off + 8], buf[off + 9], buf[off + 10], buf[off + 11]]);
            let addrs = i32::from_ne_bytes([buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]]);
            let rec_start = off;
            let rec_end = off + msglen;
            off = rec_end;

            if version != DARWIN_RTM_VERSION
                || if_index == 0
                || (flags & DARWIN_RTF_UP) == 0
                || (flags & (DARWIN_RTF_REJECT | DARWIN_RTF_BLACKHOLE | DARWIN_RTF_WASCLONED | DARWIN_RTF_IFSCOPE)) != 0
            {
                continue;
            }
            let Some(iface) = ifaces.iter().find(|i| i.index == if_index) else {
                continue;
            };

            let mut p = rec_start + DARWIN_RT_MSGHDR_LEN;
            let mut sa_slices: [Option<&[u8]>; 8] = [None; 8];
            for (i, slot) in sa_slices.iter_mut().enumerate() {
                if (addrs & (1 << i)) != 0 {
                    if p >= rec_end {
                        break;
                    }
                    let sa_len = buf[p];
                    let step = darwin_sa_step(sa_len);
                    let avail_end = (p + (sa_len as usize).max(1)).min(rec_end);
                    *slot = Some(&buf[p..avail_end]);
                    p = p.saturating_add(step);
                }
            }
            let Some(dst_sa) = sa_slices[0] else { continue };
            if (addrs & DARWIN_RTA_DST) == 0 || dst_sa.len() < 24 || dst_sa[1] != DARWIN_AF_INET6 {
                continue;
            }
            let mut prefix = [0u8; 16];
            prefix.copy_from_slice(&dst_sa[8..24]);
            if prefix[0] == 0xFE && (prefix[1] & 0xC0) == 0x80 {
                prefix[2] = 0;
                prefix[3] = 0;
            }
            let prefix_len = if (addrs & DARWIN_RTA_NETMASK) != 0 {
                if let Some(m_sa) = sa_slices[2] {
                    let raw_len = m_sa[0] as usize;
                    let mut mask = [0u8; 16];
                    if raw_len > 8 {
                        let avail = (raw_len - 8).min(16).min(m_sa.len().saturating_sub(8));
                        if avail > 0 {
                            mask[..avail].copy_from_slice(&m_sa[8..8 + avail]);
                        }
                    }
                    mask.iter().map(|b| b.count_ones() as u8).sum()
                } else {
                    continue;
                }
            } else if (flags & DARWIN_RTF_HOST) != 0 {
                128
            } else if prefix == [0u8; 16] {
                0
            } else {
                continue;
            };
            let Some(gw_sa) = sa_slices[1] else { continue };
            if (addrs & DARWIN_RTA_GATEWAY) == 0 || gw_sa.len() < 2 {
                continue;
            }
            let is_gateway = (flags & DARWIN_RTF_GATEWAY) != 0;
            let mut next_hop = [0u8; 16];
            if gw_sa[1] == DARWIN_AF_INET6 && gw_sa.len() >= 24 && is_gateway {
                next_hop.copy_from_slice(&gw_sa[8..24]);
                if next_hop[0] == 0xFE && (next_hop[1] & 0xC0) == 0x80 {
                    next_hop[2] = 0;
                    next_hop[3] = 0;
                }
            } else if gw_sa[1] != DARWIN_AF_LINK && gw_sa[1] != DARWIN_AF_INET6 {
                continue;
            }

            if !rows.iter().any(|r: &HostV6Route| {
                r.prefix == prefix
                    && r.prefix_len == prefix_len
                    && r.next_hop == next_hop
                    && r.if_index == if_index
            }) {
                rows.push(HostV6Route {
                    prefix,
                    prefix_len,
                    next_hop,
                    if_index,
                    luid: iface.luid,
                    is_gateway,
                    is_loopback: iface.is_loopback(),
                    metric: if iface.is_loopback() { 75 } else { 25 },
                });
            }
        }
    }
    if rows.is_empty() {
        for iface in ifaces {
            for a in &iface.ipv6 {
                rows.push(HostV6Route {
                    prefix: a.addr,
                    prefix_len: a.prefix_len,
                    next_hop: [0u8; 16],
                    if_index: iface.index,
                    luid: iface.luid,
                    is_gateway: false,
                    is_loopback: iface.is_loopback(),
                    metric: if iface.is_loopback() { 75 } else { 25 },
                });
            }
        }
    }
    rows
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
    key_size: usize,
    rw_sizes: &'static [usize],
    dyn_sizes: &'static [usize],
    stat_sizes: &'static [usize],
    not_found_err: DWORD,
    rows: Vec<TableRow>,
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
unsafe impl NoPadding for NsiIpv4ForwardKey {}
unsafe impl NoPadding for NsiIpv6ForwardKey {}
unsafe impl NoPadding for NsiIpForwardRw {}
unsafe impl NoPadding for NsiIpv4ForwardDynamic {}
unsafe impl NoPadding for NsiIpv6ForwardDynamic {}
unsafe impl NoPadding for NsiIpForwardStatic {}
unsafe impl NoPadding for NsiTcpStatsDynamic {}
unsafe impl NoPadding for NsiTcpStatsStatic {}
unsafe impl NoPadding for NsiUdpStatsDynamic {}

fn struct_to_bytes<T: NoPadding>(val: &T) -> Vec<u8> {
    let ptr = (val as *const T) as *const u8;
    let slice = unsafe { std::slice::from_raw_parts(ptr, size_of::<T>()) };
    slice.to_vec()
}

fn size_allowed(req: usize, allowed: &[usize]) -> bool {
    req == 0 || allowed.contains(&req)
}

fn build_ndis_ifinfo_row(iface: &HostIface) -> TableRow {
    let mut phys = IfPhysicalAddress::default();
    let copy_len = iface.mac_len.min(IF_MAX_PHYS_ADDRESS_LENGTH);
    phys.length = copy_len as u16;
    phys.address[..copy_len].copy_from_slice(&iface.mac[..copy_len]);

    let alias = IfCountedString::from_str(&iface.name);
    let rw = NsiNdisIfinfoRw {
        network_guid: iface.network_guid,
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

    let speed: u64 = if iface.is_loopback() {
        1_073_741_824
    } else if iface.is_up() {
        1_000_000_000
    } else {
        0
    };
    let dynamic = NsiNdisIfinfoDynamic {
        oper_status: if iface.is_up() {
            NET_IF_OPER_STATUS_UP
        } else {
            NET_IF_OPER_STATUS_DOWN
        },
        flags: if iface.is_up() { 0 } else { 2 },
        media_conn_state: if iface.is_up() {
            MEDIA_CONNECT_STATE_CONNECTED
        } else {
            MEDIA_CONNECT_STATE_DISCONNECTED
        },
        unk: 0,
        mtu: iface.mtu,
        xmit_speed: speed,
        rcv_speed: speed,
        ..Default::default()
    };

    let stat = NsiNdisIfinfoStatic {
        if_index: iface.index,
        descr: IfCountedString::from_str(&iface.name),
        if_type: iface.if_type,
        access_type: if iface.is_loopback() {
            NET_IF_ACCESS_LOOPBACK
        } else {
            NET_IF_ACCESS_BROADCAST
        },
        unk: 0,
        conn_type: NET_IF_CONNECTION_DEDICATED,
        if_guid: iface.if_guid,
        conn_present: if iface.is_loopback() { 0 } else { 1 },
        perm_phys_addr: phys,
        flags: if iface.is_loopback() { 0 } else { 1 },
        media_type: 0,
        phys_medium_type: if iface.if_type == IF_TYPE_IEEE80211 { 9 } else { 0 },
    };

    TableRow {
        key: iface.luid.to_le_bytes().to_vec(),
        rw: struct_to_bytes(&rw),
        dynamic: struct_to_bytes(&dynamic),
        static_data: struct_to_bytes(&stat),
    }
}

fn build_table(module: NsiModuleKind, table: DWORD) -> Result<TableSpec, DWORD> {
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
            let ifaces = enumerate_host_ifaces();
            let rows = ifaces.iter().map(build_ndis_ifinfo_row).collect();
            Ok(TableSpec {
                key_size: size_of::<u64>(),
                rw_sizes: NDIS_RW_SIZES,
                dyn_sizes: NDIS_DYN_SIZES,
                stat_sizes: NDIS_STAT_SIZES,
                not_found_err: ERROR_FILE_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ndis, NSI_NDIS_INDEX_LUID_TABLE) => {
            let ifaces = enumerate_host_ifaces();
            let rows = ifaces
                .iter()
                .map(|iface| TableRow {
                    key: iface.index.to_le_bytes().to_vec(),
                    rw: Vec::new(),
                    dynamic: Vec::new(),
                    static_data: iface.luid.to_le_bytes().to_vec(),
                })
                .collect();
            Ok(TableSpec {
                key_size: size_of::<u32>(),
                rw_sizes: &[],
                dyn_sizes: &[],
                stat_sizes: LUID_SIZES,
                not_found_err: ERROR_FILE_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE)
        | (NsiModuleKind::Ipv6, NSI_IP_COMPARTMENT_TABLE) => {
            let is_v4 = module == NsiModuleKind::Ipv4;
            let ifaces = enumerate_host_ifaces();
            let num_addrs: u32 = if is_v4 {
                ifaces.iter().map(|i| i.ipv4.len() as u32).sum()
            } else {
                ifaces.iter().map(|i| i.ipv6.len() as u32).sum()
            };
            let num_routes: u32 = if is_v4 {
                query_host_v4_routes(&ifaces).len() as u32
            } else {
                query_host_v6_routes(&ifaces).len() as u32
            };
            let cmpt_id: u32 = 1;
            let rw = NsiIpCmptRw {
                not_forwarding: 1,
                unk: 0,
                default_ttl: 64,
                unk2: 0,
            };
            let dyn_s = NsiIpCmptDynamic {
                num_ifs: ifaces.len() as u32,
                num_routes,
                unk: 0,
                num_addrs,
            };
            Ok(TableSpec {
                key_size: size_of::<u32>(),
                rw_sizes: CMPT_RW_SIZES,
                dyn_sizes: CMPT_DYN_SIZES,
                stat_sizes: &[],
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
            let dyn_s = NsiIpIcmpstatsDynamic::default();
            Ok(TableSpec {
                key_size: 0,
                rw_sizes: &[],
                dyn_sizes: ICMP_DYN_SIZES,
                stat_sizes: &[],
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
            let dyn_s = NsiIpIpstatsDynamic::default();
            let stat_s = NsiIpIpstatsStatic { reasm_timeout: 60 };
            Ok(TableSpec {
                key_size: 0,
                rw_sizes: &[],
                dyn_sizes: IPSTATS_DYN_SIZES,
                stat_sizes: IPSTATS_STAT_SIZES,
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
            let ifaces = enumerate_host_ifaces();
            let rows = ifaces
                .iter()
                .map(|iface| {
                    let mut zone_indices = [0u32; SCOPE_LEVEL_COUNT];
                    zone_indices[0] = iface.index;
                    zone_indices[1] = iface.index;
                    zone_indices[2] = iface.index;
                    let rw = NsiIpInterfaceRw {
                        router_discovery_behaviour: ROUTER_DISCOVERY_DHCP,
                        metric: if iface.is_loopback() { 75 } else { 25 },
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
                        connected: if iface.is_up() { 1 } else { 0 },
                        ..Default::default()
                    };
                    let stat_s = NsiIpInterfaceStatic::default();
                    TableRow {
                        key: iface.luid.to_le_bytes().to_vec(),
                        rw: struct_to_bytes(&rw),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    }
                })
                .collect();
            Ok(TableSpec {
                key_size: size_of::<u64>(),
                rw_sizes: IP_IF_RW_SIZES,
                dyn_sizes: IP_IF_DYN_SIZES,
                stat_sizes: IP_IF_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_UNICAST_TABLE) => {
            let ifaces = enumerate_host_ifaces();
            let mut rows = Vec::new();
            for iface in &ifaces {
                for v4 in &iface.ipv4 {
                    let key = NsiIpv4UnicastKey {
                        luid: iface.luid,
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
                key_size: size_of::<NsiIpv4UnicastKey>(),
                rw_sizes: UNICAST_RW_SIZES,
                dyn_sizes: UNICAST_DYN_SIZES,
                stat_sizes: UNICAST_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv6, NSI_IP_UNICAST_TABLE) => {
            let ifaces = enumerate_host_ifaces();
            let mut rows = Vec::new();
            for iface in &ifaces {
                for v6 in &iface.ipv6 {
                    let key = NsiIpv6UnicastKey {
                        luid: iface.luid,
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
                key_size: size_of::<NsiIpv6UnicastKey>(),
                rw_sizes: UNICAST_RW_SIZES,
                dyn_sizes: UNICAST_DYN_SIZES,
                stat_sizes: UNICAST_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_NEIGHBOUR_TABLE) => Ok(TableSpec {
            key_size: size_of::<NsiIpv4NeighbourKey>(),
            rw_sizes: NEIGH_RW_SIZES,
            dyn_sizes: NEIGH_DYN_SIZES,
            stat_sizes: &[],
            not_found_err: ERROR_NOT_FOUND,
            rows: Vec::new(),
        }),
        (NsiModuleKind::Ipv6, NSI_IP_NEIGHBOUR_TABLE) => Ok(TableSpec {
            key_size: size_of::<NsiIpv6NeighbourKey>(),
            rw_sizes: NEIGH_RW_SIZES,
            dyn_sizes: NEIGH_DYN_SIZES,
            stat_sizes: &[],
            not_found_err: ERROR_NOT_FOUND,
            rows: Vec::new(),
        }),
        (NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE) => {
            let ifaces = enumerate_host_ifaces();
            let routes = query_host_v4_routes(&ifaces);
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
                key_size: size_of::<NsiIpv4ForwardKey>(),
                rw_sizes: FWD_RW_SIZES,
                dyn_sizes: FWD_V4_DYN_SIZES,
                stat_sizes: FWD_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Ipv6, NSI_IP_FORWARD_TABLE) => {
            let ifaces = enumerate_host_ifaces();
            let routes = query_host_v6_routes(&ifaces);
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
                key_size: size_of::<NsiIpv6ForwardKey>(),
                rw_sizes: FWD_RW_SIZES,
                dyn_sizes: FWD_V6_DYN_SIZES,
                stat_sizes: FWD_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows,
            })
        }
        (NsiModuleKind::Tcp, NSI_TCP_STATS_TABLE) => {
            let dyn_s = NsiTcpStatsDynamic::default();
            let stat_s = NsiTcpStatsStatic {
                rto_algo: 4, // Van Jacobson's algorithm (MIB_TCP_RTO_VANJ)
                rto_min: 300,
                rto_max: 120_000,
                max_conns: u32::MAX,
                unk: 0,
            };
            let key_af_v4: u16 = 2; // AF_INET
            let key_af_v6: u16 = 23; // AF_INET6
            Ok(TableSpec {
                key_size: size_of::<u16>(),
                rw_sizes: &[],
                dyn_sizes: TCP_STATS_DYN_SIZES,
                stat_sizes: TCP_STATS_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows: vec![
                    TableRow {
                        key: key_af_v4.to_le_bytes().to_vec(),
                        rw: Vec::new(),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    },
                    TableRow {
                        key: key_af_v6.to_le_bytes().to_vec(),
                        rw: Vec::new(),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: struct_to_bytes(&stat_s),
                    },
                ],
            })
        }
        (NsiModuleKind::Tcp, NSI_TCP_ALL_TABLE | NSI_TCP_ESTAB_TABLE | NSI_TCP_LISTEN_TABLE) => {
            Ok(TableSpec {
                key_size: size_of::<NsiTcpConnKey>(),
                rw_sizes: &[],
                dyn_sizes: TCP_CONN_DYN_SIZES,
                stat_sizes: TCP_CONN_STAT_SIZES,
                not_found_err: ERROR_NOT_FOUND,
                rows: Vec::new(),
            })
        }
        (NsiModuleKind::Udp, NSI_UDP_STATS_TABLE) => {
            let dyn_s = NsiUdpStatsDynamic::default();
            let key_af_v4: u16 = 2;
            let key_af_v6: u16 = 23;
            Ok(TableSpec {
                key_size: size_of::<u16>(),
                rw_sizes: &[],
                dyn_sizes: UDP_STATS_DYN_SIZES,
                stat_sizes: &[],
                not_found_err: ERROR_NOT_FOUND,
                rows: vec![
                    TableRow {
                        key: key_af_v4.to_le_bytes().to_vec(),
                        rw: Vec::new(),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: Vec::new(),
                    },
                    TableRow {
                        key: key_af_v6.to_le_bytes().to_vec(),
                        rw: Vec::new(),
                        dynamic: struct_to_bytes(&dyn_s),
                        static_data: Vec::new(),
                    },
                ],
            })
        }
        (NsiModuleKind::Udp, NSI_UDP_ENDPOINT_TABLE) => Ok(TableSpec {
            key_size: size_of::<NsiUdpEndpointKey>(),
            rw_sizes: &[],
            dyn_sizes: &[],
            stat_sizes: UDP_EP_STAT_SIZES,
            not_found_err: ERROR_NOT_FOUND,
            rows: Vec::new(),
        }),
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
// Change notification registry
// ---------------------------------------------------------------------------

fn pending_notifications() -> &'static Mutex<BTreeSet<usize>> {
    static PENDING: OnceLock<Mutex<BTreeSet<usize>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(BTreeSet::new()))
}

const NSI_NOTIFICATION_HANDLE: usize = 0x4E53_4901;

// ---------------------------------------------------------------------------
// Exported NSI APIs (nsi.spec / wine/nsi.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NsiEnumerateObjectsAllParametersEx(
    params: *mut NsiEnumerateAllEx,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut p = std::ptr::read_unaligned(params);
    if p.module.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mod_id = std::ptr::read_unaligned(p.module);
    let Some(kind) = identify_module(&mod_id) else {
        return ERROR_NOT_SUPPORTED;
    };
    let spec = match build_table(kind, p.table as DWORD) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let key_size = p.key_size as usize;
    let rw_size = p.rw_size as usize;
    let dyn_size = p.dynamic_size as usize;
    let stat_size = p.static_size as usize;

    if (key_size > 0 && (key_size != spec.key_size || p.key_data.is_null()))
        || (rw_size > 0 && (!size_allowed(rw_size, spec.rw_sizes) || p.rw_data.is_null()))
        || (dyn_size > 0 && (!size_allowed(dyn_size, spec.dyn_sizes) || p.dynamic_data.is_null()))
        || (stat_size > 0 && (!size_allowed(stat_size, spec.stat_sizes) || p.static_data.is_null()))
    {
        return ERROR_INVALID_PARAMETER;
    }

    let want_data = key_size > 0 || rw_size > 0 || dyn_size > 0 || stat_size > 0;
    let total = spec.rows.len();

    if !want_data {
        p.count = total;
        std::ptr::write_unaligned(params, p);
        return ERROR_SUCCESS;
    }

    let capacity = p.count;
    let to_copy = total.min(capacity);
    for (i, row) in spec.rows.iter().take(to_copy).enumerate() {
        if key_size > 0 {
            write_slice_padded((p.key_data as *mut u8).add(i * key_size), key_size, &row.key);
        }
        if rw_size > 0 {
            write_slice_padded((p.rw_data as *mut u8).add(i * rw_size), rw_size, &row.rw);
        }
        if dyn_size > 0 {
            write_slice_padded(
                (p.dynamic_data as *mut u8).add(i * dyn_size),
                dyn_size,
                &row.dynamic,
            );
        }
        if stat_size > 0 {
            write_slice_padded(
                (p.static_data as *mut u8).add(i * stat_size),
                stat_size,
                &row.static_data,
            );
        }
    }

    if total <= capacity {
        p.count = total;
        std::ptr::write_unaligned(params, p);
        ERROR_SUCCESS
    } else {
        p.count = capacity;
        std::ptr::write_unaligned(params, p);
        ERROR_MORE_DATA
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

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiAllocateAndGetTable(
    unk: DWORD,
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
    if count.is_null()
        || (key_size > 0 && key_data.is_null())
        || (rw_size > 0 && rw_data.is_null())
        || (dynamic_size > 0 && dynamic_data.is_null())
        || (static_size > 0 && static_data.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }

    let sizes = [key_size, rw_size, dynamic_size, static_size];
    let mut data: [*mut c_void; 4] = [std::ptr::null_mut(); 4];
    let mut num: DWORD = 64;
    let mut err: DWORD = ERROR_OUTOFMEMORY;

    for _attempt in 0..5 {
        let mut alloc_ok = true;
        for i in 0..4 {
            if sizes[i] > 0 {
                let bytes = (sizes[i] as usize).saturating_mul(num.max(1) as usize);
                let p = crate::heap::alloc(bytes, true);
                if p.is_null() {
                    alloc_ok = false;
                    break;
                }
                data[i] = p;
            }
        }
        if !alloc_ok {
            NsiFreeTable(data[0], data[1], data[2], data[3]);
            return ERROR_OUTOFMEMORY;
        }

        err = NsiEnumerateObjectsAllParameters(
            unk,
            0,
            module,
            table,
            data[0],
            sizes[0],
            data[1],
            sizes[1],
            data[2],
            sizes[2],
            data[3],
            sizes[3],
            &mut num,
        );
        if err != ERROR_MORE_DATA {
            break;
        }
        NsiFreeTable(data[0], data[1], data[2], data[3]);
        data = [std::ptr::null_mut(); 4];

        let mut needed_count: DWORD = 0;
        let probe_err = NsiEnumerateObjectsAllParameters(
            unk,
            0,
            module,
            table,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut needed_count,
        );
        if probe_err != ERROR_SUCCESS {
            return probe_err;
        }
        err = ERROR_OUTOFMEMORY;
        num = needed_count.saturating_add(needed_count >> 4).max(1);
    }

    if err == ERROR_SUCCESS {
        if key_size > 0 {
            std::ptr::write_unaligned(key_data, data[0]);
        }
        if rw_size > 0 {
            std::ptr::write_unaligned(rw_data, data[1]);
        }
        if dynamic_size > 0 {
            std::ptr::write_unaligned(dynamic_data, data[2]);
        }
        if static_size > 0 {
            std::ptr::write_unaligned(static_data, data[3]);
        }
        std::ptr::write_unaligned(count, num);
    } else {
        NsiFreeTable(data[0], data[1], data[2], data[3]);
    }
    err
}

pub unsafe extern "win64" fn NsiFreeTable(
    key_data: *mut c_void,
    rw_data: *mut c_void,
    dynamic_data: *mut c_void,
    static_data: *mut c_void,
) {
    if !key_data.is_null() {
        crate::heap::free(key_data);
    }
    if !rw_data.is_null() {
        crate::heap::free(rw_data);
    }
    if !dynamic_data.is_null() {
        crate::heap::free(dynamic_data);
    }
    if !static_data.is_null() {
        crate::heap::free(static_data);
    }
}

pub unsafe extern "win64" fn NsiGetAllParametersEx(
    params: *mut NsiGetAllParametersEx,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let p = std::ptr::read_unaligned(params);
    if p.module.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mod_id = std::ptr::read_unaligned(p.module);
    let Some(kind) = identify_module(&mod_id) else {
        return ERROR_NOT_SUPPORTED;
    };
    let spec = match build_table(kind, p.table as DWORD) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let key_size = p.key_size as usize;
    let rw_size = p.rw_size as usize;
    let dyn_size = p.dynamic_size as usize;
    let stat_size = p.static_size as usize;

    if key_size != spec.key_size
        || (key_size > 0 && p.key.is_null())
        || (rw_size > 0 && (!size_allowed(rw_size, spec.rw_sizes) || p.rw_data.is_null()))
        || (dyn_size > 0 && (!size_allowed(dyn_size, spec.dyn_sizes) || p.dynamic_data.is_null()))
        || (stat_size > 0 && (!size_allowed(stat_size, spec.stat_sizes) || p.static_data.is_null()))
    {
        return ERROR_INVALID_PARAMETER;
    }

    let mut key_buf = vec![0u8; key_size];
    if key_size > 0 {
        std::ptr::copy_nonoverlapping(p.key as *const u8, key_buf.as_mut_ptr(), key_size);
    }

    let Some(row) = spec.rows.iter().find(|r| r.key == key_buf) else {
        return spec.not_found_err;
    };

    if rw_size > 0 {
        write_slice_padded(p.rw_data as *mut u8, rw_size, &row.rw);
    }
    if dyn_size > 0 {
        write_slice_padded(p.dynamic_data as *mut u8, dyn_size, &row.dynamic);
    }
    if stat_size > 0 {
        write_slice_padded(p.static_data as *mut u8, stat_size, &row.static_data);
    }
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
    if p.module.is_null() || p.data.is_null() || p.data_size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mod_id = std::ptr::read_unaligned(p.module);
    let Some(kind) = identify_module(&mod_id) else {
        return ERROR_NOT_SUPPORTED;
    };
    let spec = match build_table(kind, p.table as DWORD) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let key_size = p.key_size as usize;
    if key_size != spec.key_size || (key_size > 0 && p.key.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }

    let mut key_buf = vec![0u8; key_size];
    if key_size > 0 {
        std::ptr::copy_nonoverlapping(p.key as *const u8, key_buf.as_mut_ptr(), key_size);
    }

    let Some(row) = spec.rows.iter().find(|r| r.key == key_buf) else {
        return spec.not_found_err;
    };

    let src: &[u8] = match p.param_type as DWORD {
        NSI_PARAM_TYPE_RW => &row.rw,
        NSI_PARAM_TYPE_DYNAMIC => &row.dynamic,
        NSI_PARAM_TYPE_STATIC => &row.static_data,
        _ => return ERROR_INVALID_PARAMETER,
    };

    let off = p.data_offset as usize;
    let sz = p.data_size as usize;
    let Some(end) = off.checked_add(sz) else {
        return ERROR_INVALID_PARAMETER;
    };
    if end > src.len() {
        return ERROR_INVALID_PARAMETER;
    }

    std::ptr::copy_nonoverlapping(src[off..end].as_ptr(), p.data as *mut u8, sz);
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
    if identify_module(&mod_id).is_none() {
        return ERROR_NOT_SUPPORTED;
    }
    if p.ovr.is_null() {
        return ERROR_NOT_SUPPORTED;
    }
    pending_notifications().lock().unwrap().insert(p.ovr as usize);
    if !p.handle.is_null() {
        std::ptr::write_unaligned(p.handle, NSI_NOTIFICATION_HANDLE as HANDLE);
    }
    ERROR_IO_PENDING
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
    if ovr.is_null() {
        return ERROR_NOT_FOUND;
    }
    if pending_notifications().lock().unwrap().remove(&(ovr as usize)) {
        ERROR_SUCCESS
    } else {
        ERROR_NOT_FOUND
    }
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
