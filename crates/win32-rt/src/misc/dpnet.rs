// Ported from Wine 11.23 dlls/dpnet/, include/dplay8.h, include/dpaddr.h,
// and include/dplobby8.h (LGPL-2.1-or-later)

//! `dpnet.dll`: DirectPlay 8 networking, addressing, lobby, and threadpool runtime.
//!
//! Exports `DirectPlay8Create`, `DllGetClassObject`, `DllCanUnloadNow`,
//! `DllRegisterServer`, and `DllUnregisterServer`.
//! Implements:
//! - `IDirectPlay8Address` (22 slots) + `IDirectPlay8AddressIP` (9 slots) on a
//!   shared COM object with canonical `IUnknown` identity, URL building/parsing
//!   (`x-directplay:/key=val;...#hex`), component store, and DP4 address import.
//! - `IDirectPlay8Peer` (37 slots), `IDirectPlay8Client` (22 slots),
//!   `IDirectPlay8Server` (34 slots) with SP enumeration, app/peer/group state,
//!   caps, and local host addressing.
//! - `IDirectPlay8LobbiedApplication` (12 slots), `IDirectPlay8LobbyClient`
//!   (11 slots), and `IDirectPlay8ThreadPool` (8 slots).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// GUIDs, Error Codes & Structures (dplay8.h / dpaddr.h / dplobby8.h)
// ============================================================================

pub const CLSID_DIRECTPLAY8_PEER: Guid = guid("286f484d-375e-4458-a272-b138e2f80a6a");
pub const CLSID_DIRECTPLAY8_CLIENT: Guid = guid("743f1dc6-5aba-429f-8bdf-c54d03253dc2");
pub const CLSID_DIRECTPLAY8_SERVER: Guid = guid("da825e1b-6830-43d7-835d-0b5ad82956a2");
pub const CLSID_DIRECTPLAY8_ADDRESS: Guid = guid("934a9523-a3ca-4bc5-ada0-d6d95d979421");
pub const CLSID_DIRECTPLAY8_LOBBIED_APP: Guid = guid("667955ad-6b3b-43ca-b949-bc69b5baff7f");
pub const CLSID_DIRECTPLAY8_LOBBY_CLIENT: Guid = guid("3b2b6775-70b6-45af-8dea-a209c69559f3");
pub const CLSID_DIRECTPLAY8_THREADPOOL: Guid = guid("fc47060e-6153-4b34-b975-8e4121eb7f3c");

pub const IID_IDIRECTPLAY8_PEER: Guid = guid("5102dacf-241b-11d3-aea7-006097b01411");
pub const IID_IDIRECTPLAY8_CLIENT: Guid = guid("5102dacd-241b-11d3-aea7-006097b01411");
pub const IID_IDIRECTPLAY8_SERVER: Guid = guid("5102dace-241b-11d3-aea7-006097b01411");
pub const IID_IDIRECTPLAY8_ADDRESS: Guid = guid("83783300-4063-4c8a-9db3-82830a7feb31");
pub const IID_IDIRECTPLAY8_ADDRESS_IP: Guid = guid("e5a0e990-2bad-430b-87da-a142cf75de58");
pub const IID_IDIRECTPLAY8_LOBBIED_APP: Guid = guid("819074a3-016c-11d3-ae14-006097b01411");
pub const IID_IDIRECTPLAY8_LOBBY_CLIENT: Guid = guid("819074a2-016c-11d3-ae14-006097b01411");
pub const IID_IDIRECTPLAY8_THREADPOOL: Guid = guid("0d22ee73-4a46-4a0d-89b2-045b4d666425");

pub const CLSID_DP8SP_TCPIP: Guid = guid("ebfe7ba0-628d-11d2-ae0f-006097b01411");
pub const CLSID_DP8SP_IPX: Guid = guid("53934290-628d-11d2-ae0f-006097b01411");
const DEFAULT_ADAPTER_GUID: Guid = guid("4ce725f6-d3c0-dade-ba6f-11f965bc4299");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

const fn make_dpn_success(code: u32) -> HRESULT {
    ((0x015u32 << 16) | (0x8000u32 + code)) as HRESULT
}
const fn make_dpn_err(code: u32) -> HRESULT {
    (0x8000_0000u32 | (0x015u32 << 16) | (0x8000u32 + code)) as HRESULT
}

pub const DPN_OK: HRESULT = S_OK;
pub const DPNSUCCESS_EQUAL: HRESULT = make_dpn_success(0x05);
pub const DPNSUCCESS_NOTEQUAL: HRESULT = make_dpn_success(0x0A);
pub const DPNSUCCESS_PENDING: HRESULT = make_dpn_success(0x0E);

pub const DPNERR_GENERIC: HRESULT = E_FAIL;
pub const DPNERR_INVALIDPARAM: HRESULT = E_INVALIDARG;
pub const DPNERR_UNSUPPORTED: HRESULT = E_NOTIMPL;
pub const DPNERR_INVALIDPOINTER: HRESULT = E_POINTER;
pub const DPNERR_ALREADYINITIALIZED: HRESULT = make_dpn_err(0x080);
pub const DPNERR_BUFFERTOOSMALL: HRESULT = make_dpn_err(0x100);
pub const DPNERR_DOESNOTEXIST: HRESULT = make_dpn_err(0x180);
pub const DPNERR_HOSTING: HRESULT = make_dpn_err(0x250);
pub const DPNERR_INVALIDFLAGS: HRESULT = make_dpn_err(0x340);
pub const DPNERR_INVALIDGROUP: HRESULT = make_dpn_err(0x350);
pub const DPNERR_INVALIDOBJECT: HRESULT = make_dpn_err(0x400);
pub const DPNERR_INVALIDPLAYER: HRESULT = make_dpn_err(0x420);
pub const DPNERR_INVALIDURL: HRESULT = make_dpn_err(0x450);
pub const DPNERR_NOCONNECTION: HRESULT = make_dpn_err(0x480);
pub const DPNERR_NOMOREADDRESSCOMPONENTS: HRESULT = make_dpn_err(0x500);
pub const DPNERR_UNINITIALIZED: HRESULT = make_dpn_err(0x640);

pub const DPNA_DATATYPE_STRING: DWORD = 1;
pub const DPNA_DATATYPE_DWORD: DWORD = 2;
pub const DPNA_DATATYPE_GUID: DWORD = 3;
pub const DPNA_DATATYPE_BINARY: DWORD = 4;
pub const DPNA_DATATYPE_STRING_ANSI: DWORD = 5;

pub const DPNENUM_PLAYERS: DWORD = 0x0001;
pub const DPNENUM_GROUPS: DWORD = 0x0010;
pub const DPNINFO_NAME: DWORD = 0x0001;
pub const DPNINFO_DATA: DWORD = 0x0002;
pub const DPNPLAYER_LOCAL: DWORD = 0x0002;
pub const DPNPLAYER_HOST: DWORD = 0x0004;

pub type DPNID = DWORD;
pub type DPNHANDLE = DWORD;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpnApplicationDesc {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub guid_instance: Guid,
    pub guid_application: Guid,
    pub dw_max_players: DWORD,
    pub dw_current_players: DWORD,
    pub pwsz_session_name: *mut u16,
    pub pwsz_password: *mut u16,
    pub pv_reserved_data: *mut c_void,
    pub dw_reserved_data_size: DWORD,
    pub _pad0: DWORD,
    pub pv_application_reserved_data: *mut c_void,
    pub dw_application_reserved_data_size: DWORD,
    pub _pad1: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnApplicationDesc>() == 96);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DpnCaps {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub dw_connect_timeout: DWORD,
    pub dw_connect_retries: DWORD,
    pub dw_timeout_until_keep_alive: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnCaps>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DpnSpCaps {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub dw_num_threads: DWORD,
    pub dw_default_enum_count: DWORD,
    pub dw_default_enum_retry_interval: DWORD,
    pub dw_default_enum_timeout: DWORD,
    pub dw_max_enum_payload_size: DWORD,
    pub dw_buffers_per_thread: DWORD,
    pub dw_system_buffer_size: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnSpCaps>() == 36);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpnServiceProviderInfo {
    pub dw_flags: DWORD,
    pub guid: Guid,
    pub _pad0: DWORD,
    pub pwsz_name: *mut u16,
    pub pv_reserved: *mut c_void,
    pub dw_reserved: DWORD,
    pub _pad1: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnServiceProviderInfo>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpnPlayerInfo {
    pub dw_size: DWORD,
    pub dw_info_flags: DWORD,
    pub pwsz_name: *mut u16,
    pub pv_data: *mut c_void,
    pub dw_data_size: DWORD,
    pub dw_player_flags: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnPlayerInfo>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpnGroupInfo {
    pub dw_size: DWORD,
    pub dw_info_flags: DWORD,
    pub pwsz_name: *mut u16,
    pub pv_data: *mut c_void,
    pub dw_data_size: DWORD,
    pub dw_group_flags: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnGroupInfo>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DpnConnectionInfo {
    pub dw_size: DWORD,
    pub dw_round_trip_latency_ms: DWORD,
    pub dw_throughput_bps: DWORD,
    pub dw_peak_throughput_bps: DWORD,
    pub dw_bytes_sent_guaranteed: DWORD,
    pub dw_packets_sent_guaranteed: DWORD,
    pub dw_bytes_sent_non_guaranteed: DWORD,
    pub dw_packets_sent_non_guaranteed: DWORD,
    pub dw_bytes_retried: DWORD,
    pub dw_packets_retried: DWORD,
    pub dw_bytes_dropped: DWORD,
    pub dw_packets_dropped: DWORD,
    pub dw_messages_transmitted_high_priority: DWORD,
    pub dw_messages_timed_out_high_priority: DWORD,
    pub dw_messages_transmitted_normal_priority: DWORD,
    pub dw_messages_timed_out_normal_priority: DWORD,
    pub dw_messages_transmitted_low_priority: DWORD,
    pub dw_messages_timed_out_low_priority: DWORD,
    pub dw_bytes_received_guaranteed: DWORD,
    pub dw_packets_received_guaranteed: DWORD,
    pub dw_bytes_received_non_guaranteed: DWORD,
    pub dw_packets_received_non_guaranteed: DWORD,
    pub dw_messages_received: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnConnectionInfo>() == 92);

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct SockAddrIn {
    pub sin_family: u16,
    pub sin_port: u16,
    pub sin_addr: u32,
    pub sin_zero: [u8; 8],
}
const _: () = assert!(std::mem::size_of::<SockAddrIn>() == 16);

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Shared Service Provider Enumeration & Formatting Helpers
// ============================================================================

unsafe fn enum_service_providers_impl(
    pguid_sp: *const Guid,
    p_info_buf: *mut u8,
    pcb_enum_data: *mut DWORD,
    pc_returned: *mut DWORD,
) -> HRESULT {
    if pcb_enum_data.is_null() || pc_returned.is_null() {
        return DPNERR_INVALIDPOINTER;
    }
    let (entry_guid, name_str) = match read_guid(pguid_sp) {
        None => (CLSID_DP8SP_TCPIP, "DirectPlay8 TCP/IP Service Provider"),
        Some(g) if g == CLSID_DP8SP_TCPIP => (DEFAULT_ADAPTER_GUID, "Local Area Connection - IPv4"),
        Some(_) => return DPNERR_DOESNOTEXIST,
    };
    let name_w: Vec<u16> = name_str.encode_utf16().chain(std::iter::once(0)).collect();
    let struct_sz = std::mem::size_of::<DpnServiceProviderInfo>();
    let needed = struct_sz + name_w.len() * 2;
    let cap = std::ptr::read_unaligned(pcb_enum_data) as usize;
    std::ptr::write_unaligned(pcb_enum_data, needed as DWORD);
    std::ptr::write_unaligned(pc_returned, 1);
    if cap < needed {
        return DPNERR_BUFFERTOOSMALL;
    }
    if p_info_buf.is_null() {
        return DPNERR_INVALIDPOINTER;
    }
    let name_ptr = p_info_buf.add(struct_sz);
    std::ptr::copy_nonoverlapping(name_w.as_ptr() as *const u8, name_ptr, name_w.len() * 2);
    std::ptr::write_unaligned(
        p_info_buf as *mut DpnServiceProviderInfo,
        DpnServiceProviderInfo {
            dw_flags: 0,
            guid: entry_guid,
            _pad0: 0,
            pwsz_name: name_ptr as *mut u16,
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            _pad1: 0,
        },
    );
    DPN_OK
}

fn format_guid_escaped(g: &Guid) -> String {
    format!(
        "%7B{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}%7D",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

fn parse_guid_str(raw: &str) -> Option<Guid> {
    let s = raw.trim().trim_start_matches('{').trim_end_matches('}');
    if s.len() != 36 {
        return None;
    }
    let b = s.as_bytes();
    if b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let d1 = u32::from_str_radix(s.get(0..8)?, 16).ok()?;
    let d2 = u16::from_str_radix(s.get(9..13)?, 16).ok()?;
    let d3 = u16::from_str_radix(s.get(14..18)?, 16).ok()?;
    let mut d4 = [0u8; 8];
    d4[0] = u8::from_str_radix(s.get(19..21)?, 16).ok()?;
    d4[1] = u8::from_str_radix(s.get(21..23)?, 16).ok()?;
    for i in 0..6 {
        let start = 24 + i * 2;
        d4[2 + i] = u8::from_str_radix(s.get(start..start + 2)?, 16).ok()?;
    }
    Some(Guid::new(d1, d2, d3, d4))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex_str, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ============================================================================
// IDirectPlay8Address (22 slots) + IDirectPlay8AddressIP (9 slots)
// ============================================================================

#[derive(Clone, PartialEq, Eq)]
enum AddrCompValue {
    StringW(String),
    StringA(String),
    Dword(DWORD),
    Guid(Guid),
    Binary(Vec<u8>),
}

#[derive(Clone, PartialEq, Eq)]
struct AddrComponent {
    name: String,
    value: AddrCompValue,
}

#[derive(Default, Clone)]
struct AddressState {
    components: Vec<AddrComponent>,
    user_data: Vec<u8>,
}

impl AddressState {
    fn set_component(&mut self, name: &str, value: AddrCompValue) {
        if let Some(c) = self.components.iter_mut().find(|c| c.name.eq_ignore_ascii_case(name)) {
            c.value = value;
        } else {
            self.components.push(AddrComponent { name: name.to_string(), value });
        }
    }

    fn get_component(&self, name: &str) -> Option<&AddrComponent> {
        self.components.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    fn get_guid(&self, name: &str) -> Option<Guid> {
        match &self.get_component(name)?.value {
            AddrCompValue::Guid(g) => Some(*g),
            _ => None,
        }
    }

    fn build_url(&self) -> String {
        let mut s = String::from("x-directplay:/");
        for (i, c) in self.components.iter().enumerate() {
            if i > 0 {
                s.push(';');
            }
            s.push_str(&c.name);
            s.push('=');
            match &c.value {
                AddrCompValue::Guid(g) => s.push_str(&format_guid_escaped(g)),
                AddrCompValue::StringW(v) | AddrCompValue::StringA(v) => s.push_str(v),
                AddrCompValue::Dword(v) => s.push_str(&v.to_string()),
                AddrCompValue::Binary(b) => {
                    for &byte in b {
                        s.push_str(&format!("%{byte:02X}"));
                    }
                }
            }
        }
        if !self.user_data.is_empty() {
            s.push('#');
            for &byte in &self.user_data {
                s.push_str(&format!("%{byte:02X}"));
            }
        }
        s
    }

    fn parse_url(&mut self, url: &str) -> Result<(), HRESULT> {
        let prefix = "x-directplay:/";
        if url.len() < prefix.len() || !url.is_char_boundary(prefix.len()) {
            return Err(DPNERR_INVALIDURL);
        }
        if !url[..prefix.len()].eq_ignore_ascii_case(prefix) {
            return Err(DPNERR_INVALIDURL);
        }
        self.components.clear();
        self.user_data.clear();
        let rest = &url[prefix.len()..];
        let (body, ud) = match rest.split_once('#') {
            Some((b, u)) => (b, Some(u)),
            None => (rest, None),
        };
        for pair in body.split(';').filter(|p| !p.is_empty()) {
            let Some((k, raw_v)) = pair.split_once('=') else {
                return Err(DPNERR_INVALIDURL);
            };
            let decoded = percent_decode(raw_v);
            let val = if k.eq_ignore_ascii_case("provider")
                || k.eq_ignore_ascii_case("device")
                || k.eq_ignore_ascii_case("applicationinstance")
                || k.eq_ignore_ascii_case("program")
            {
                if let Some(g) = parse_guid_str(&decoded) {
                    AddrCompValue::Guid(g)
                } else if decoded.eq_ignore_ascii_case("IP") {
                    AddrCompValue::Guid(CLSID_DP8SP_TCPIP)
                } else if decoded.eq_ignore_ascii_case("IPX") {
                    AddrCompValue::Guid(CLSID_DP8SP_IPX)
                } else {
                    AddrCompValue::StringW(decoded)
                }
            } else if k.eq_ignore_ascii_case("port")
                || k.eq_ignore_ascii_case("baud")
                || k.eq_ignore_ascii_case("traversalmode")
            {
                if let Ok(n) = decoded.parse::<DWORD>() {
                    AddrCompValue::Dword(n)
                } else {
                    AddrCompValue::StringW(decoded)
                }
            } else {
                AddrCompValue::StringW(decoded)
            };
            self.set_component(k, val);
        }
        if let Some(u) = ud {
            self.user_data = percent_decode(u).into_bytes();
        }
        Ok(())
    }
}

#[repr(C)]
struct AddressObj {
    /// Offset 0: canonical `IUnknown` + `IDirectPlay8Address`.
    vtbl_addr: *const usize,
    /// Secondary: `IDirectPlay8AddressIP`.
    vtbl_ip: *const usize,
    refs: AtomicU32,
    state: Mutex<AddressState>,
}

impl Drop for AddressObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

const ADDR_OFF_IP: usize = std::mem::offset_of!(AddressObj, vtbl_ip);

impl AddressObj {
    fn new() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            vtbl_addr: dp8_addr_vtbl(),
            vtbl_ip: dp8_addr_ip_vtbl(),
            refs: AtomicU32::new(1),
            state: Mutex::new(AddressState::default()),
        }))
    }

    #[inline]
    unsafe fn from_off(this: *mut c_void, off: usize) -> *mut Self {
        let addr = this as usize;
        if addr < off || addr - off == 0 {
            std::ptr::null_mut()
        } else {
            (addr - off) as *mut Self
        }
    }

    unsafe fn from_addr_checked(p: *mut c_void) -> Option<*mut Self> {
        if p.is_null() {
            return None;
        }
        let vt = std::ptr::read_unaligned(p as *const *const usize);
        if vt == dp8_addr_vtbl() {
            Some(p as *mut Self)
        } else {
            None
        }
    }

    unsafe fn qi(obj: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if obj.is_null() {
            return DPNERR_INVALIDOBJECT;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let ptr = if iid == IID_IUnknown || iid == IID_IDIRECTPLAY8_ADDRESS {
            &raw mut (*obj).vtbl_addr as *mut c_void
        } else if iid == IID_IDIRECTPLAY8_ADDRESS_IP {
            &raw mut (*obj).vtbl_ip as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*obj).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, ptr);
        DPN_OK
    }

    unsafe fn add_ref(obj: *mut Self) -> u32 {
        if obj.is_null() {
            return 0;
        }
        (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release(obj: *mut Self) -> u32 {
        if obj.is_null() {
            return 0;
        }
        let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(obj));
            0
        } else {
            prev - 1
        }
    }
}

unsafe fn write_comp_value(
    val: &AddrCompValue,
    buf: *mut u8,
    psize: *mut DWORD,
    ptype: *mut DWORD,
) -> HRESULT {
    let (dtype, bytes): (DWORD, Vec<u8>) = match val {
        AddrCompValue::StringW(s) => (
            DPNA_DATATYPE_STRING,
            s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect(),
        ),
        AddrCompValue::StringA(s) => {
            let mut v = s.as_bytes().to_vec();
            v.push(0);
            (DPNA_DATATYPE_STRING_ANSI, v)
        }
        AddrCompValue::Dword(d) => (DPNA_DATATYPE_DWORD, d.to_le_bytes().to_vec()),
        AddrCompValue::Guid(g) => (DPNA_DATATYPE_GUID, g.to_bytes().to_vec()),
        AddrCompValue::Binary(b) => (DPNA_DATATYPE_BINARY, b.clone()),
    };
    if !ptype.is_null() {
        std::ptr::write_unaligned(ptype, dtype);
    }
    let cap = std::ptr::read_unaligned(psize) as usize;
    std::ptr::write_unaligned(psize, bytes.len() as DWORD);
    if buf.is_null() || cap < bytes.len() {
        return DPNERR_BUFFERTOOSMALL;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    DPN_OK
}

unsafe extern "win64" fn addr_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    AddressObj::qi(AddressObj::from_off(this, 0), riid, ppv)
}
unsafe extern "win64" fn addr_add_ref(this: *mut c_void) -> u32 {
    AddressObj::add_ref(AddressObj::from_off(this, 0))
}
unsafe extern "win64" fn addr_release(this: *mut c_void) -> u32 {
    AddressObj::release(AddressObj::from_off(this, 0))
}
unsafe extern "win64" fn addr_build_from_url_w(this: *mut c_void, url: *const u16) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if url.is_null() { return DPNERR_INVALIDPOINTER; }
    let s = crate::strings::from_wide(url);
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.parse_url(&s) {
        Ok(()) => DPN_OK,
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn addr_build_from_url_a(this: *mut c_void, url: *const u8) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if url.is_null() { return DPNERR_INVALIDPOINTER; }
    let s = crate::strings::from_ansi(url);
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.parse_url(&s) {
        Ok(()) => DPN_OK,
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn addr_duplicate(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let snapshot = (*o).state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let dup = AddressObj::new();
    *(*dup).state.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
    std::ptr::write_unaligned(out, dup as *mut c_void);
    DPN_OK
}
unsafe extern "win64" fn addr_set_equal(this: *mut c_void, other: *mut c_void) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let Some(other_obj) = AddressObj::from_addr_checked(other) else {
        return DPNERR_INVALIDPARAM;
    };
    if o == other_obj { return DPN_OK; }
    let snapshot = (*other_obj).state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    *(*o).state.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
    DPN_OK
}
unsafe extern "win64" fn addr_is_equal(this: *mut c_void, other: *mut c_void) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let Some(other_obj) = AddressObj::from_addr_checked(other) else {
        return DPNERR_INVALIDPARAM;
    };
    if o == other_obj { return DPNSUCCESS_EQUAL; }
    let a = (*o).state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let b = (*other_obj).state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if a.user_data == b.user_data && a.components == b.components {
        DPNSUCCESS_EQUAL
    } else {
        DPNSUCCESS_NOTEQUAL
    }
}
unsafe extern "win64" fn addr_clear(this: *mut c_void) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    st.components.clear();
    st.user_data.clear();
    DPN_OK
}
unsafe extern "win64" fn addr_get_url_w(this: *mut c_void, buf: *mut u16, plen: *mut DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if plen.is_null() { return DPNERR_INVALIDPOINTER; }
    let cap = std::ptr::read_unaligned(plen) as usize;
    if buf.is_null() && cap != 0 { return DPNERR_INVALIDPOINTER; }
    let url = (*o).state.lock().unwrap_or_else(|e| e.into_inner()).build_url();
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    std::ptr::write_unaligned(plen, wide.len() as DWORD);
    if buf.is_null() || cap < wide.len() {
        return DPNERR_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, buf as *mut u8, wide.len() * 2);
    DPN_OK
}
unsafe extern "win64" fn addr_get_url_a(this: *mut c_void, buf: *mut u8, plen: *mut DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if plen.is_null() { return DPNERR_INVALIDPOINTER; }
    let cap = std::ptr::read_unaligned(plen) as usize;
    if buf.is_null() && cap != 0 { return DPNERR_INVALIDPOINTER; }
    let url = (*o).state.lock().unwrap_or_else(|e| e.into_inner()).build_url();
    let needed = url.len() + 1;
    std::ptr::write_unaligned(plen, needed as DWORD);
    if buf.is_null() || cap < needed {
        return DPNERR_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(url.as_ptr(), buf, url.len());
    *buf.add(url.len()) = 0;
    DPN_OK
}
unsafe extern "win64" fn addr_get_sp(this: *mut c_void, out: *mut Guid) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.get_guid("provider") else { return DPNERR_DOESNOTEXIST; };
    write_guid(out, g);
    DPN_OK
}
unsafe extern "win64" fn addr_get_user_data(this: *mut c_void, buf: *mut u8, psize: *mut DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if psize.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.user_data.is_empty() { return DPNERR_DOESNOTEXIST; }
    let cap = std::ptr::read_unaligned(psize) as usize;
    std::ptr::write_unaligned(psize, st.user_data.len() as DWORD);
    if buf.is_null() || cap < st.user_data.len() { return DPNERR_BUFFERTOOSMALL; }
    std::ptr::copy_nonoverlapping(st.user_data.as_ptr(), buf, st.user_data.len());
    DPN_OK
}
unsafe extern "win64" fn addr_set_sp(this: *mut c_void, sp: *const Guid) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let Some(g) = read_guid(sp) else { return DPNERR_INVALIDPOINTER; };
    (*o).state.lock().unwrap_or_else(|e| e.into_inner()).set_component("provider", AddrCompValue::Guid(g));
    DPN_OK
}
unsafe extern "win64" fn addr_set_user_data(this: *mut c_void, data: *const u8, sz: DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut v = Vec::new();
    if sz > 0 {
        if data.is_null() { return DPNERR_INVALIDPOINTER; }
        let n = (sz as usize).min(64 * 1024);
        v.resize(n, 0);
        std::ptr::copy_nonoverlapping(data, v.as_mut_ptr(), n);
    }
    (*o).state.lock().unwrap_or_else(|e| e.into_inner()).user_data = v;
    DPN_OK
}
unsafe extern "win64" fn addr_get_num_components(this: *mut c_void, out: *mut DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let n = (*o).state.lock().unwrap_or_else(|e| e.into_inner()).components.len();
    std::ptr::write_unaligned(out, n as DWORD);
    DPN_OK
}
unsafe extern "win64" fn addr_get_component_by_name(
    this: *mut c_void,
    name: *const u16,
    buf: *mut u8,
    psize: *mut DWORD,
    ptype: *mut DWORD,
) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if name.is_null() || psize.is_null() || ptype.is_null() { return DPNERR_INVALIDPOINTER; }
    let key = crate::strings::from_wide(name);
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(comp) = st.get_component(&key) else { return DPNERR_DOESNOTEXIST; };
    write_comp_value(&comp.value, buf, psize, ptype)
}
unsafe extern "win64" fn addr_get_component_by_index(
    this: *mut c_void,
    idx: DWORD,
    name_buf: *mut u16,
    pname_len: *mut DWORD,
    buf: *mut u8,
    psize: *mut DWORD,
    ptype: *mut DWORD,
) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if pname_len.is_null() || psize.is_null() || ptype.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(comp) = st.components.get(idx as usize) else {
        return DPNERR_NOMOREADDRESSCOMPONENTS;
    };
    let name_w: Vec<u16> = comp.name.encode_utf16().chain(std::iter::once(0)).collect();
    let name_cap = std::ptr::read_unaligned(pname_len) as usize;
    std::ptr::write_unaligned(pname_len, name_w.len() as DWORD);
    let name_too_small = name_buf.is_null() || name_cap < name_w.len();
    if !name_too_small {
        std::ptr::copy_nonoverlapping(name_w.as_ptr() as *const u8, name_buf as *mut u8, name_w.len() * 2);
    }
    let val_hr = write_comp_value(&comp.value, buf, psize, ptype);
    if name_too_small || val_hr == DPNERR_BUFFERTOOSMALL {
        DPNERR_BUFFERTOOSMALL
    } else {
        val_hr
    }
}
unsafe extern "win64" fn addr_add_component(
    this: *mut c_void,
    name: *const u16,
    data: *const u8,
    sz: DWORD,
    dtype: DWORD,
) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if name.is_null() || data.is_null() { return DPNERR_INVALIDPOINTER; }
    let key = crate::strings::from_wide(name);
    let val = match dtype {
        DPNA_DATATYPE_STRING => {
            if sz < 2 || (sz & 1) != 0 { return DPNERR_INVALIDPARAM; }
            AddrCompValue::StringW(crate::strings::from_wide(data as *const u16))
        }
        DPNA_DATATYPE_STRING_ANSI => {
            if sz == 0 { return DPNERR_INVALIDPARAM; }
            AddrCompValue::StringA(crate::strings::from_ansi(data))
        }
        DPNA_DATATYPE_DWORD => {
            if sz != 4 { return DPNERR_INVALIDPARAM; }
            AddrCompValue::Dword(std::ptr::read_unaligned(data as *const DWORD))
        }
        DPNA_DATATYPE_GUID => {
            if sz != 16 { return DPNERR_INVALIDPARAM; }
            AddrCompValue::Guid(std::ptr::read_unaligned(data as *const Guid))
        }
        DPNA_DATATYPE_BINARY => {
            let n = (sz as usize).min(64 * 1024);
            let mut v = vec![0u8; n];
            if n > 0 { std::ptr::copy_nonoverlapping(data, v.as_mut_ptr(), n); }
            AddrCompValue::Binary(v)
        }
        _ => return DPNERR_INVALIDPARAM,
    };
    (*o).state.lock().unwrap_or_else(|e| e.into_inner()).set_component(&key, val);
    DPN_OK
}
unsafe extern "win64" fn addr_get_device(this: *mut c_void, out: *mut Guid) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.get_guid("device") else { return DPNERR_DOESNOTEXIST; };
    write_guid(out, g);
    DPN_OK
}
unsafe extern "win64" fn addr_set_device(this: *mut c_void, dev: *const Guid) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let Some(g) = read_guid(dev) else { return DPNERR_INVALIDPOINTER; };
    (*o).state.lock().unwrap_or_else(|e| e.into_inner()).set_component("device", AddrCompValue::Guid(g));
    DPN_OK
}
unsafe extern "win64" fn addr_build_from_dp4(this: *mut c_void, data: *const u8, sz: DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, 0);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if data.is_null() || sz < 20 { return DPNERR_INVALIDPARAM; }
    let n = (sz as usize).min(64 * 1024);
    let mut blob = vec![0u8; n];
    std::ptr::copy_nonoverlapping(data, blob.as_mut_ptr(), n);
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    st.components.clear();
    let mut off = 0usize;
    while off + 20 <= blob.len() {
        let mut gb = [0u8; 16];
        gb.copy_from_slice(&blob[off..off + 16]);
        let g = Guid::from_bytes(gb);
        let csz = u32::from_le_bytes([blob[off + 16], blob[off + 17], blob[off + 18], blob[off + 19]]) as usize;
        off += 20;
        if off + csz > blob.len() { break; }
        let chunk = &blob[off..off + csz];
        off += csz;
        if g == crate::misc::dplayx::DPAID_SERVICEPROVIDER && chunk.len() >= 16 {
            let mut spb = [0u8; 16];
            spb.copy_from_slice(&chunk[..16]);
            let sp = Guid::from_bytes(spb);
            let mapped = if sp == crate::misc::dplayx::DPSPGUID_TCPIP { CLSID_DP8SP_TCPIP } else { sp };
            st.set_component("provider", AddrCompValue::Guid(mapped));
        } else if g == crate::misc::dplayx::DPAID_INET {
            let end = chunk.iter().position(|&b| b == 0).unwrap_or(chunk.len());
            st.set_component("hostname", AddrCompValue::StringW(String::from_utf8_lossy(&chunk[..end]).into_owned()));
        } else if g == crate::misc::dplayx::DPAID_INETPORT && chunk.len() >= 2 {
            let port = u16::from_le_bytes([chunk[0], chunk[1]]) as DWORD;
            st.set_component("port", AddrCompValue::Dword(port));
        }
    }
    DPN_OK
}

fn dp8_addr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            addr_qi as *const () as usize,
            addr_add_ref as *const () as usize,
            addr_release as *const () as usize,
            addr_build_from_url_w as *const () as usize,
            addr_build_from_url_a as *const () as usize,
            addr_duplicate as *const () as usize,
            addr_set_equal as *const () as usize,
            addr_is_equal as *const () as usize,
            addr_clear as *const () as usize,
            addr_get_url_w as *const () as usize,
            addr_get_url_a as *const () as usize,
            addr_get_sp as *const () as usize,
            addr_get_user_data as *const () as usize,
            addr_set_sp as *const () as usize,
            addr_set_user_data as *const () as usize,
            addr_get_num_components as *const () as usize,
            addr_get_component_by_name as *const () as usize,
            addr_get_component_by_index as *const () as usize,
            addr_add_component as *const () as usize,
            addr_get_device as *const () as usize,
            addr_set_device as *const () as usize,
            addr_build_from_dp4 as *const () as usize,
        ]
    })
}

// --- IDirectPlay8AddressIP (9 slots) ---

unsafe extern "win64" fn addrip_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    AddressObj::qi(AddressObj::from_off(this, ADDR_OFF_IP), riid, ppv)
}
unsafe extern "win64" fn addrip_add_ref(this: *mut c_void) -> u32 {
    AddressObj::add_ref(AddressObj::from_off(this, ADDR_OFF_IP))
}
unsafe extern "win64" fn addrip_release(this: *mut c_void) -> u32 {
    AddressObj::release(AddressObj::from_off(this, ADDR_OFF_IP))
}
unsafe extern "win64" fn addrip_build_from_sockaddr(this: *mut c_void, sa_ptr: *const SockAddrIn) -> HRESULT {
    let o = AddressObj::from_off(this, ADDR_OFF_IP);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if sa_ptr.is_null() { return DPNERR_INVALIDPOINTER; }
    let sa = std::ptr::read_unaligned(sa_ptr);
    let ip = sa.sin_addr.to_ne_bytes();
    let host = format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = u16::from_be(sa.sin_port) as DWORD;
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    st.components.clear();
    st.set_component("provider", AddrCompValue::Guid(CLSID_DP8SP_TCPIP));
    st.set_component("hostname", AddrCompValue::StringW(host));
    if port != 0 {
        st.set_component("port", AddrCompValue::Dword(port));
    }
    DPN_OK
}
unsafe extern "win64" fn addrip_build_address(this: *mut c_void, host_w: *const u16, port: u16) -> HRESULT {
    let o = AddressObj::from_off(this, ADDR_OFF_IP);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if host_w.is_null() { return DPNERR_INVALIDPOINTER; }
    let host = crate::strings::from_wide(host_w);
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    st.components.clear();
    st.set_component("provider", AddrCompValue::Guid(CLSID_DP8SP_TCPIP));
    st.set_component("hostname", AddrCompValue::StringW(host));
    if port != 0 {
        st.set_component("port", AddrCompValue::Dword(port as DWORD));
    }
    DPN_OK
}
unsafe extern "win64" fn addrip_build_local_address(this: *mut c_void, adapter: *const Guid, port: u16) -> HRESULT {
    let o = AddressObj::from_off(this, ADDR_OFF_IP);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    st.components.clear();
    st.set_component("provider", AddrCompValue::Guid(CLSID_DP8SP_TCPIP));
    if let Some(g) = read_guid(adapter) {
        st.set_component("device", AddrCompValue::Guid(g));
    }
    if port != 0 {
        st.set_component("port", AddrCompValue::Dword(port as DWORD));
    }
    DPN_OK
}
unsafe extern "win64" fn addrip_get_sock_address(this: *mut c_void, out: *mut SockAddrIn, psize: *mut DWORD) -> HRESULT {
    let o = AddressObj::from_off(this, ADDR_OFF_IP);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if psize.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    let needed = std::mem::size_of::<SockAddrIn>() as DWORD;
    let cap = std::ptr::read_unaligned(psize);
    std::ptr::write_unaligned(psize, needed);
    if out.is_null() || cap < needed { return DPNERR_BUFFERTOOSMALL; }
    let port = match st.get_component("port").map(|c| &c.value) {
        Some(AddrCompValue::Dword(p)) => (*p as u16).to_be(),
        _ => 0,
    };
    let ip_bytes = match st.get_component("hostname").map(|c| &c.value) {
        Some(AddrCompValue::StringW(h)) | Some(AddrCompValue::StringA(h)) => {
            if let Ok(v4) = h.parse::<std::net::Ipv4Addr>() {
                v4.octets()
            } else {
                [127, 0, 0, 1]
            }
        }
        _ => [0, 0, 0, 0],
    };
    std::ptr::write_unaligned(
        out,
        SockAddrIn {
            sin_family: 2,
            sin_port: port,
            sin_addr: u32::from_ne_bytes(ip_bytes),
            sin_zero: [0; 8],
        },
    );
    DPN_OK
}
unsafe extern "win64" fn addrip_get_local_address(this: *mut c_void, adapter: *mut Guid, pport: *mut u16) -> HRESULT {
    let o = AddressObj::from_off(this, ADDR_OFF_IP);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if adapter.is_null() || pport.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(adapter, st.get_guid("device").unwrap_or(DEFAULT_ADAPTER_GUID));
    let port = match st.get_component("port").map(|c| &c.value) {
        Some(AddrCompValue::Dword(p)) => *p as u16,
        _ => 0,
    };
    std::ptr::write_unaligned(pport, port);
    DPN_OK
}
unsafe extern "win64" fn addrip_get_address(this: *mut c_void, host_buf: *mut u16, plen: *mut DWORD, pport: *mut u16) -> HRESULT {
    let o = AddressObj::from_off(this, ADDR_OFF_IP);
    if o.is_null() { return DPNERR_INVALIDOBJECT; }
    if plen.is_null() || pport.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
    let host = match st.get_component("hostname").map(|c| &c.value) {
        Some(AddrCompValue::StringW(h)) | Some(AddrCompValue::StringA(h)) => h.clone(),
        _ => return DPNERR_DOESNOTEXIST,
    };
    let port = match st.get_component("port").map(|c| &c.value) {
        Some(AddrCompValue::Dword(p)) => *p as u16,
        _ => 0,
    };
    std::ptr::write_unaligned(pport, port);
    let wide: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
    let cap = std::ptr::read_unaligned(plen) as usize;
    std::ptr::write_unaligned(plen, wide.len() as DWORD);
    if host_buf.is_null() || cap < wide.len() { return DPNERR_BUFFERTOOSMALL; }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, host_buf as *mut u8, wide.len() * 2);
    DPN_OK
}

fn dp8_addr_ip_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            addrip_qi as *const () as usize,
            addrip_add_ref as *const () as usize,
            addrip_release as *const () as usize,
            addrip_build_from_sockaddr as *const () as usize,
            addrip_build_address as *const () as usize,
            addrip_build_local_address as *const () as usize,
            addrip_get_sock_address as *const () as usize,
            addrip_get_local_address as *const () as usize,
            addrip_get_address as *const () as usize,
        ]
    })
}

// ============================================================================
// Shared Session Core for IDirectPlay8Peer / Client / Server
// ============================================================================

#[derive(Clone)]
struct Dp8AppDescOwned {
    flags: DWORD,
    guid_instance: Guid,
    guid_application: Guid,
    max_players: DWORD,
    session_name: String,
    password: String,
    reserved: Vec<u8>,
    app_reserved: Vec<u8>,
}

#[derive(Clone)]
struct Dp8Group {
    name: String,
    data: Vec<u8>,
    flags: DWORD,
    ctx: usize,
    members: Vec<DPNID>,
}

struct Dp8NodeState {
    initialized: bool,
    hosting: bool,
    user_ctx: usize,
    msg_handler: usize,
    init_flags: DWORD,
    local_name: String,
    local_data: Vec<u8>,
    local_ctx: usize,
    local_id: DPNID,
    caps: DpnCaps,
    sp_caps: DpnSpCaps,
    app_desc: Option<Dp8AppDescOwned>,
    next_id: DPNID,
    groups: BTreeMap<DPNID, Dp8Group>,
}

impl Default for Dp8NodeState {
    fn default() -> Self {
        Self {
            initialized: false,
            hosting: false,
            user_ctx: 0,
            msg_handler: 0,
            init_flags: 0,
            local_name: String::new(),
            local_data: Vec::new(),
            local_ctx: 0,
            local_id: 1,
            caps: DpnCaps {
                dw_size: std::mem::size_of::<DpnCaps>() as DWORD,
                dw_flags: 0,
                dw_connect_timeout: 200,
                dw_connect_retries: 14,
                dw_timeout_until_keep_alive: 25_000,
            },
            sp_caps: DpnSpCaps {
                dw_size: std::mem::size_of::<DpnSpCaps>() as DWORD,
                dw_flags: 0x0F,
                dw_num_threads: 3,
                dw_default_enum_count: 5,
                dw_default_enum_retry_interval: 1500,
                dw_default_enum_timeout: 1500,
                dw_max_enum_payload_size: 983,
                dw_buffers_per_thread: 1,
                dw_system_buffer_size: 0x10000,
            },
            app_desc: None,
            next_id: 100,
            groups: BTreeMap::new(),
        }
    }
}

struct Dp8NodeInner {
    iid: Guid,
    state: Mutex<Dp8NodeState>,
}

impl Drop for Dp8NodeInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDp8Node = *mut ComObj<Dp8NodeInner>;

unsafe fn read_app_desc(p: *const DpnApplicationDesc) -> Result<Dp8AppDescOwned, HRESULT> {
    if p.is_null() {
        return Err(DPNERR_INVALIDPOINTER);
    }
    let d = std::ptr::read_unaligned(p);
    if d.dw_size != std::mem::size_of::<DpnApplicationDesc>() as DWORD {
        return Err(DPNERR_INVALIDPARAM);
    }
    let sname = if d.pwsz_session_name.is_null() {
        String::new()
    } else {
        crate::strings::from_wide(d.pwsz_session_name)
    };
    let pwd = if d.pwsz_password.is_null() {
        String::new()
    } else {
        crate::strings::from_wide(d.pwsz_password)
    };
    let mut res = Vec::new();
    if d.dw_reserved_data_size > 0 && !d.pv_reserved_data.is_null() {
        let n = (d.dw_reserved_data_size as usize).min(64 * 1024);
        res.resize(n, 0);
        std::ptr::copy_nonoverlapping(d.pv_reserved_data as *const u8, res.as_mut_ptr(), n);
    }
    let mut app_res = Vec::new();
    if d.dw_application_reserved_data_size > 0 && !d.pv_application_reserved_data.is_null() {
        let n = (d.dw_application_reserved_data_size as usize).min(64 * 1024);
        app_res.resize(n, 0);
        std::ptr::copy_nonoverlapping(d.pv_application_reserved_data as *const u8, app_res.as_mut_ptr(), n);
    }
    let inst = if d.guid_instance == Guid::ZERO {
        Guid::from_bytes(crate::misc::new_guid())
    } else {
        d.guid_instance
    };
    Ok(Dp8AppDescOwned {
        flags: d.dw_flags,
        guid_instance: inst,
        guid_application: d.guid_application,
        max_players: d.dw_max_players,
        session_name: sname,
        password: pwd,
        reserved: res,
        app_reserved: app_res,
    })
}

unsafe fn write_app_desc(desc: &Dp8AppDescOwned, cur_players: DWORD, buf: *mut u8, psz: *mut DWORD) -> HRESULT {
    if psz.is_null() {
        return DPNERR_INVALIDPOINTER;
    }
    let hdr_sz = std::mem::size_of::<DpnApplicationDesc>();
    let name_w: Vec<u16> = desc.session_name.encode_utf16().chain(std::iter::once(0)).collect();
    let pwd_w: Vec<u16> = desc.password.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = hdr_sz + name_w.len() * 2 + pwd_w.len() * 2 + desc.reserved.len() + desc.app_reserved.len();
    let cap = std::ptr::read_unaligned(psz) as usize;
    std::ptr::write_unaligned(psz, needed as DWORD);
    if buf.is_null() || cap < needed {
        return DPNERR_BUFFERTOOSMALL;
    }
    let np = buf.add(hdr_sz);
    let pp = np.add(name_w.len() * 2);
    let rp = pp.add(pwd_w.len() * 2);
    let arp = rp.add(desc.reserved.len());
    std::ptr::copy_nonoverlapping(name_w.as_ptr() as *const u8, np, name_w.len() * 2);
    std::ptr::copy_nonoverlapping(pwd_w.as_ptr() as *const u8, pp, pwd_w.len() * 2);
    if !desc.reserved.is_empty() {
        std::ptr::copy_nonoverlapping(desc.reserved.as_ptr(), rp, desc.reserved.len());
    }
    if !desc.app_reserved.is_empty() {
        std::ptr::copy_nonoverlapping(desc.app_reserved.as_ptr(), arp, desc.app_reserved.len());
    }
    std::ptr::write_unaligned(
        buf as *mut DpnApplicationDesc,
        DpnApplicationDesc {
            dw_size: hdr_sz as DWORD,
            dw_flags: desc.flags,
            guid_instance: desc.guid_instance,
            guid_application: desc.guid_application,
            dw_max_players: desc.max_players,
            dw_current_players: cur_players,
            pwsz_session_name: np as *mut u16,
            pwsz_password: pp as *mut u16,
            pv_reserved_data: if desc.reserved.is_empty() { std::ptr::null_mut() } else { rp as *mut c_void },
            dw_reserved_data_size: desc.reserved.len() as DWORD,
            _pad0: 0,
            pv_application_reserved_data: if desc.app_reserved.is_empty() { std::ptr::null_mut() } else { arp as *mut c_void },
            dw_application_reserved_data_size: desc.app_reserved.len() as DWORD,
            _pad1: 0,
        },
    );
    DPN_OK
}

unsafe extern "win64" fn node_qi(this: PDp8Node, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return DPNERR_INVALIDOBJECT;
    }
    let iid = ComObj::inner(this).iid;
    qi_helper(this, riid, ppv, &[iid])
}

unsafe extern "win64" fn node_initialize(this: PDp8Node, ctx: *mut c_void, pfn: usize, fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if pfn == 0 { return DPNERR_INVALIDPARAM; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized { return DPNERR_ALREADYINITIALIZED; }
    st.initialized = true;
    st.user_ctx = ctx as usize;
    st.msg_handler = pfn;
    st.init_flags = fl;
    DPN_OK
}

unsafe extern "win64" fn node_enum_sp(
    this: PDp8Node,
    sp: *const Guid,
    _app: *const Guid,
    buf: *mut u8,
    psz: *mut DWORD,
    pc_ret: *mut DWORD,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    enum_service_providers_impl(sp, buf, psz, pc_ret)
}

unsafe extern "win64" fn node_cancel_async(this: PDp8Node, _h: DPNHANDLE, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPN_OK
}

unsafe extern "win64" fn node_host(
    this: PDp8Node,
    app_desc: *const DpnApplicationDesc,
    _devs: *mut *mut c_void,
    _c_devs: DWORD,
    _sec: *const c_void,
    _cred: *const c_void,
    player_ctx: *mut c_void,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let desc = match read_app_desc(app_desc) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized { return DPNERR_UNINITIALIZED; }
    if st.hosting { return DPNERR_HOSTING; }
    st.app_desc = Some(desc);
    st.local_ctx = player_ctx as usize;
    st.hosting = true;
    DPN_OK
}

unsafe extern "win64" fn node_get_app_desc(this: PDp8Node, buf: *mut u8, psz: *mut DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref desc) = st.app_desc else { return DPNERR_NOCONNECTION; };
    write_app_desc(desc, 1, buf, psz)
}

unsafe extern "win64" fn node_set_app_desc(this: PDp8Node, pad: *const DpnApplicationDesc, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let desc = match read_app_desc(pad) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized { return DPNERR_UNINITIALIZED; }
    st.app_desc = Some(desc);
    DPN_OK
}

unsafe extern "win64" fn node_set_local_info(
    this: PDp8Node,
    info: *const DpnPlayerInfo,
    _ctx: *mut c_void,
    ph_async: *mut DPNHANDLE,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if info.is_null() { return DPNERR_INVALIDPOINTER; }
    let pi = std::ptr::read_unaligned(info);
    if pi.dw_size != std::mem::size_of::<DpnPlayerInfo>() as DWORD { return DPNERR_INVALIDPARAM; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if (pi.dw_info_flags & DPNINFO_NAME) != 0 {
        st.local_name = if pi.pwsz_name.is_null() { String::new() } else { crate::strings::from_wide(pi.pwsz_name) };
    }
    if (pi.dw_info_flags & DPNINFO_DATA) != 0 {
        let mut v = Vec::new();
        if pi.dw_data_size > 0 && !pi.pv_data.is_null() {
            let n = (pi.dw_data_size as usize).min(64 * 1024);
            v.resize(n, 0);
            std::ptr::copy_nonoverlapping(pi.pv_data as *const u8, v.as_mut_ptr(), n);
        }
        st.local_data = v;
    }
    if !ph_async.is_null() { std::ptr::write_unaligned(ph_async, 0); }
    DPN_OK
}

unsafe extern "win64" fn node_get_peer_info(
    this: PDp8Node,
    dpnid: DPNID,
    buf: *mut u8,
    psz: *mut DWORD,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if psz.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if dpnid != st.local_id && dpnid != 0 { return DPNERR_INVALIDPLAYER; }
    let hdr_sz = std::mem::size_of::<DpnPlayerInfo>();
    let name_w: Vec<u16> = st.local_name.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = hdr_sz + name_w.len() * 2 + st.local_data.len();
    let cap = std::ptr::read_unaligned(psz) as usize;
    std::ptr::write_unaligned(psz, needed as DWORD);
    if buf.is_null() || cap < needed { return DPNERR_BUFFERTOOSMALL; }
    let np = buf.add(hdr_sz);
    let dp = np.add(name_w.len() * 2);
    std::ptr::copy_nonoverlapping(name_w.as_ptr() as *const u8, np, name_w.len() * 2);
    if !st.local_data.is_empty() {
        std::ptr::copy_nonoverlapping(st.local_data.as_ptr(), dp, st.local_data.len());
    }
    std::ptr::write_unaligned(buf as *mut DpnPlayerInfo, DpnPlayerInfo {
        dw_size: hdr_sz as DWORD,
        dw_info_flags: DPNINFO_NAME | DPNINFO_DATA,
        pwsz_name: np as *mut u16,
        pv_data: if st.local_data.is_empty() { std::ptr::null_mut() } else { dp as *mut c_void },
        dw_data_size: st.local_data.len() as DWORD,
        dw_player_flags: DPNPLAYER_LOCAL | if st.hosting { DPNPLAYER_HOST } else { 0 },
    });
    DPN_OK
}

unsafe extern "win64" fn node_create_group(
    this: PDp8Node,
    info: *const DpnGroupInfo,
    group_ctx: *mut c_void,
    _async_ctx: *mut c_void,
    ph_async: *mut DPNHANDLE,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if info.is_null() { return DPNERR_INVALIDPOINTER; }
    let gi = std::ptr::read_unaligned(info);
    let name = if gi.pwsz_name.is_null() { String::new() } else { crate::strings::from_wide(gi.pwsz_name) };
    let mut data = Vec::new();
    if gi.dw_data_size > 0 && !gi.pv_data.is_null() {
        let n = (gi.dw_data_size as usize).min(64 * 1024);
        data.resize(n, 0);
        std::ptr::copy_nonoverlapping(gi.pv_data as *const u8, data.as_mut_ptr(), n);
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(100);
    st.groups.insert(id, Dp8Group { name, data, flags: gi.dw_group_flags, ctx: group_ctx as usize, members: Vec::new() });
    if !ph_async.is_null() { std::ptr::write_unaligned(ph_async, id); }
    DPN_OK
}

unsafe extern "win64" fn node_destroy_group(this: PDp8Node, gid: DPNID, _ctx: *mut c_void, _ph: *mut DPNHANDLE, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.groups.remove(&gid).is_some() { DPN_OK } else { DPNERR_INVALIDGROUP }
}

unsafe extern "win64" fn node_add_player_to_group(this: PDp8Node, gid: DPNID, pid: DPNID, _ctx: *mut c_void, _ph: *mut DPNHANDLE, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.groups.get_mut(&gid) else { return DPNERR_INVALIDGROUP; };
    if !g.members.contains(&pid) { g.members.push(pid); }
    DPN_OK
}

unsafe extern "win64" fn node_remove_player_from_group(this: PDp8Node, gid: DPNID, pid: DPNID, _ctx: *mut c_void, _ph: *mut DPNHANDLE, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.groups.get_mut(&gid) else { return DPNERR_INVALIDGROUP; };
    g.members.retain(|&p| p != pid);
    DPN_OK
}

unsafe extern "win64" fn node_set_group_info(this: PDp8Node, gid: DPNID, info: *const DpnGroupInfo, _ctx: *mut c_void, _ph: *mut DPNHANDLE, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if info.is_null() { return DPNERR_INVALIDPOINTER; }
    let gi = std::ptr::read_unaligned(info);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.groups.get_mut(&gid) else { return DPNERR_INVALIDGROUP; };
    if (gi.dw_info_flags & DPNINFO_NAME) != 0 {
        g.name = if gi.pwsz_name.is_null() { String::new() } else { crate::strings::from_wide(gi.pwsz_name) };
    }
    if (gi.dw_info_flags & DPNINFO_DATA) != 0 {
        let mut v = Vec::new();
        if gi.dw_data_size > 0 && !gi.pv_data.is_null() {
            let n = (gi.dw_data_size as usize).min(64 * 1024);
            v.resize(n, 0);
            std::ptr::copy_nonoverlapping(gi.pv_data as *const u8, v.as_mut_ptr(), n);
        }
        g.data = v;
    }
    DPN_OK
}

unsafe extern "win64" fn node_get_group_info(this: PDp8Node, gid: DPNID, buf: *mut u8, psz: *mut DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if psz.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.groups.get(&gid) else { return DPNERR_INVALIDGROUP; };
    let hdr_sz = std::mem::size_of::<DpnGroupInfo>();
    let name_w: Vec<u16> = g.name.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = hdr_sz + name_w.len() * 2 + g.data.len();
    let cap = std::ptr::read_unaligned(psz) as usize;
    std::ptr::write_unaligned(psz, needed as DWORD);
    if buf.is_null() || cap < needed { return DPNERR_BUFFERTOOSMALL; }
    let np = buf.add(hdr_sz);
    let dp = np.add(name_w.len() * 2);
    std::ptr::copy_nonoverlapping(name_w.as_ptr() as *const u8, np, name_w.len() * 2);
    if !g.data.is_empty() { std::ptr::copy_nonoverlapping(g.data.as_ptr(), dp, g.data.len()); }
    std::ptr::write_unaligned(buf as *mut DpnGroupInfo, DpnGroupInfo {
        dw_size: hdr_sz as DWORD,
        dw_info_flags: DPNINFO_NAME | DPNINFO_DATA,
        pwsz_name: np as *mut u16,
        pv_data: if g.data.is_empty() { std::ptr::null_mut() } else { dp as *mut c_void },
        dw_data_size: g.data.len() as DWORD,
        dw_group_flags: g.flags,
    });
    DPN_OK
}

unsafe extern "win64" fn node_enum_players_and_groups(this: PDp8Node, out: *mut DPNID, pcnt: *mut DWORD, fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if pcnt.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut ids = Vec::new();
    if (fl & DPNENUM_PLAYERS) != 0 && st.hosting {
        ids.push(st.local_id);
    }
    if (fl & DPNENUM_GROUPS) != 0 {
        ids.extend(st.groups.keys().copied());
    }
    let cap = std::ptr::read_unaligned(pcnt) as usize;
    std::ptr::write_unaligned(pcnt, ids.len() as DWORD);
    if cap < ids.len() { return DPNERR_BUFFERTOOSMALL; }
    if !ids.is_empty() {
        if out.is_null() { return DPNERR_INVALIDPOINTER; }
        for (i, id) in ids.iter().enumerate() {
            std::ptr::write_unaligned(out.add(i), *id);
        }
    }
    DPN_OK
}

unsafe extern "win64" fn node_enum_group_members(this: PDp8Node, gid: DPNID, out: *mut DPNID, pcnt: *mut DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if pcnt.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.groups.get(&gid) else { return DPNERR_INVALIDGROUP; };
    let cap = std::ptr::read_unaligned(pcnt) as usize;
    std::ptr::write_unaligned(pcnt, g.members.len() as DWORD);
    if cap < g.members.len() { return DPNERR_BUFFERTOOSMALL; }
    if !g.members.is_empty() {
        if out.is_null() { return DPNERR_INVALIDPOINTER; }
        for (i, &id) in g.members.iter().enumerate() {
            std::ptr::write_unaligned(out.add(i), id);
        }
    }
    DPN_OK
}

unsafe extern "win64" fn node_get_local_host_addresses(this: PDp8Node, out: *mut *mut c_void, pcnt: *mut DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if pcnt.is_null() { return DPNERR_INVALIDPOINTER; }
    let cap = std::ptr::read_unaligned(pcnt);
    std::ptr::write_unaligned(pcnt, 1);
    if out.is_null() || cap < 1 { return DPNERR_BUFFERTOOSMALL; }
    let addr = AddressObj::new();
    {
        let mut ast = (*addr).state.lock().unwrap_or_else(|e| e.into_inner());
        ast.set_component("provider", AddrCompValue::Guid(CLSID_DP8SP_TCPIP));
        ast.set_component("hostname", AddrCompValue::StringW("127.0.0.1".to_string()));
    }
    std::ptr::write_unaligned(out, addr as *mut c_void);
    DPN_OK
}

unsafe extern "win64" fn node_get_peer_address(this: PDp8Node, _id: DPNID, out: *mut *mut c_void, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let addr = AddressObj::new();
    {
        let mut ast = (*addr).state.lock().unwrap_or_else(|e| e.into_inner());
        ast.set_component("provider", AddrCompValue::Guid(CLSID_DP8SP_TCPIP));
        ast.set_component("hostname", AddrCompValue::StringW("127.0.0.1".to_string()));
    }
    std::ptr::write_unaligned(out, addr as *mut c_void);
    DPN_OK
}

unsafe extern "win64" fn node_close(this: PDp8Node, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = false;
    st.hosting = false;
    st.app_desc = None;
    st.groups.clear();
    DPN_OK
}

unsafe extern "win64" fn node_return_buffer(this: PDp8Node, _h: DPNHANDLE, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPN_OK
}

unsafe extern "win64" fn node_get_player_context(this: PDp8Node, id: DPNID, out: *mut *mut c_void, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if id != st.local_id { return DPNERR_INVALIDPLAYER; }
    std::ptr::write_unaligned(out, st.local_ctx as *mut c_void);
    DPN_OK
}

unsafe extern "win64" fn node_get_group_context(this: PDp8Node, gid: DPNID, out: *mut *mut c_void, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(g) = st.groups.get(&gid) else { return DPNERR_INVALIDGROUP; };
    std::ptr::write_unaligned(out, g.ctx as *mut c_void);
    DPN_OK
}

unsafe extern "win64" fn node_get_caps(this: PDp8Node, out: *mut DpnCaps, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let cur = std::ptr::read_unaligned(out);
    if cur.dw_size != std::mem::size_of::<DpnCaps>() as DWORD { return DPNERR_INVALIDPARAM; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, st.caps);
    DPN_OK
}

unsafe extern "win64" fn node_set_caps(this: PDp8Node, caps: *const DpnCaps, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if caps.is_null() { return DPNERR_INVALIDPOINTER; }
    let c = std::ptr::read_unaligned(caps);
    if c.dw_size != std::mem::size_of::<DpnCaps>() as DWORD { return DPNERR_INVALIDPARAM; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).caps = c;
    DPN_OK
}

unsafe extern "win64" fn node_set_sp_caps(this: PDp8Node, _sp: *const Guid, caps: *const DpnSpCaps, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if caps.is_null() { return DPNERR_INVALIDPOINTER; }
    let c = std::ptr::read_unaligned(caps);
    if c.dw_size != std::mem::size_of::<DpnSpCaps>() as DWORD { return DPNERR_INVALIDPARAM; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).sp_caps = c;
    DPN_OK
}

unsafe extern "win64" fn node_get_sp_caps(this: PDp8Node, _sp: *const Guid, out: *mut DpnSpCaps, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let cur = std::ptr::read_unaligned(out);
    if cur.dw_size != std::mem::size_of::<DpnSpCaps>() as DWORD { return DPNERR_INVALIDPARAM; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, st.sp_caps);
    DPN_OK
}

unsafe extern "win64" fn node_get_conn_info(this: PDp8Node, _id: DPNID, out: *mut DpnConnectionInfo, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let cur = std::ptr::read_unaligned(out);
    if cur.dw_size != std::mem::size_of::<DpnConnectionInfo>() as DWORD { return DPNERR_INVALIDPARAM; }
    std::ptr::write_unaligned(out, DpnConnectionInfo {
        dw_size: std::mem::size_of::<DpnConnectionInfo>() as DWORD,
        dw_round_trip_latency_ms: 1,
        dw_throughput_bps: 100_000_000,
        dw_peak_throughput_bps: 100_000_000,
        ..Default::default()
    });
    DPN_OK
}

unsafe extern "win64" fn client_get_conn_info(this: PDp8Node, out: *mut DpnConnectionInfo, fl: DWORD) -> HRESULT {
    node_get_conn_info(this, 0, out, fl)
}

unsafe extern "win64" fn node_get_send_queue_info(this: PDp8Node, _id: DPNID, pmsgs: *mut DWORD, pbytes: *mut DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if !pmsgs.is_null() { std::ptr::write_unaligned(pmsgs, 0); }
    if !pbytes.is_null() { std::ptr::write_unaligned(pbytes, 0); }
    DPN_OK
}

unsafe extern "win64" fn client_get_send_queue_info(this: PDp8Node, pmsgs: *mut DWORD, pbytes: *mut DWORD, fl: DWORD) -> HRESULT {
    node_get_send_queue_info(this, 0, pmsgs, pbytes, fl)
}

unsafe extern "win64" fn client_get_server_info(this: PDp8Node, buf: *mut u8, psz: *mut DWORD, fl: DWORD) -> HRESULT {
    node_get_peer_info(this, 0, buf, psz, fl)
}

unsafe extern "win64" fn client_get_server_address(this: PDp8Node, out: *mut *mut c_void, fl: DWORD) -> HRESULT {
    node_get_peer_address(this, 0, out, fl)
}

unsafe extern "win64" fn node_register_lobby(this: PDp8Node, _h: DPNHANDLE, _app: *mut c_void, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPN_OK
}

unsafe extern "win64" fn node_terminate_session(this: PDp8Node, _data: *const u8, _sz: DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.hosting = false;
    DPN_OK
}

unsafe extern "win64" fn node_unimpl_connect(
    this: PDp8Node, _a: usize, _b: usize, _c: usize, _d: usize, _e: usize, _f: usize, _g: usize, _h: usize, _i: usize, _j: usize, _k: usize,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPNERR_NOCONNECTION
}

unsafe extern "win64" fn node_unimpl_send(
    this: PDp8Node, _a: usize, _b: usize, _c: usize, _d: usize, _e: usize, _f: usize, _g: usize,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPNERR_NOCONNECTION
}

unsafe extern "win64" fn node_destroy_peer(this: PDp8Node, _id: DPNID, _data: *const u8, _sz: DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPNERR_INVALIDPLAYER
}

fn dp8_peer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 37]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            node_qi as *const () as usize,
            com_add_ref::<Dp8NodeInner> as *const () as usize,
            com_release::<Dp8NodeInner> as *const () as usize,
            node_initialize as *const () as usize,
            node_enum_sp as *const () as usize,
            node_cancel_async as *const () as usize,
            node_unimpl_connect as *const () as usize,
            node_unimpl_send as *const () as usize,
            node_get_send_queue_info as *const () as usize,
            node_host as *const () as usize,
            node_get_app_desc as *const () as usize,
            node_set_app_desc as *const () as usize,
            node_create_group as *const () as usize,
            node_destroy_group as *const () as usize,
            node_add_player_to_group as *const () as usize,
            node_remove_player_from_group as *const () as usize,
            node_set_group_info as *const () as usize,
            node_get_group_info as *const () as usize,
            node_enum_players_and_groups as *const () as usize,
            node_enum_group_members as *const () as usize,
            node_set_local_info as *const () as usize,
            node_get_peer_info as *const () as usize,
            node_get_peer_address as *const () as usize,
            node_get_local_host_addresses as *const () as usize,
            node_close as *const () as usize,
            node_unimpl_connect as *const () as usize, // EnumHosts
            node_destroy_peer as *const () as usize,
            node_return_buffer as *const () as usize,
            node_get_player_context as *const () as usize,
            node_get_group_context as *const () as usize,
            node_get_caps as *const () as usize,
            node_set_caps as *const () as usize,
            node_set_sp_caps as *const () as usize,
            node_get_sp_caps as *const () as usize,
            node_get_conn_info as *const () as usize,
            node_register_lobby as *const () as usize,
            node_terminate_session as *const () as usize,
        ]
    })
}

fn dp8_client_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            node_qi as *const () as usize,
            com_add_ref::<Dp8NodeInner> as *const () as usize,
            com_release::<Dp8NodeInner> as *const () as usize,
            node_initialize as *const () as usize,
            node_enum_sp as *const () as usize,
            node_unimpl_connect as *const () as usize, // EnumHosts
            node_cancel_async as *const () as usize,
            node_unimpl_connect as *const () as usize, // Connect
            node_unimpl_send as *const () as usize,    // Send
            client_get_send_queue_info as *const () as usize,
            node_get_app_desc as *const () as usize,
            node_set_local_info as *const () as usize,
            client_get_server_info as *const () as usize,
            client_get_server_address as *const () as usize,
            node_close as *const () as usize,
            node_return_buffer as *const () as usize,
            node_get_caps as *const () as usize,
            node_set_caps as *const () as usize,
            node_set_sp_caps as *const () as usize,
            node_get_sp_caps as *const () as usize,
            client_get_conn_info as *const () as usize,
            node_register_lobby as *const () as usize,
        ]
    })
}

fn dp8_server_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 34]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            node_qi as *const () as usize,
            com_add_ref::<Dp8NodeInner> as *const () as usize,
            com_release::<Dp8NodeInner> as *const () as usize,
            node_initialize as *const () as usize,
            node_enum_sp as *const () as usize,
            node_cancel_async as *const () as usize,
            node_get_send_queue_info as *const () as usize,
            node_get_app_desc as *const () as usize,
            node_set_local_info as *const () as usize,
            node_get_peer_info as *const () as usize,
            node_get_peer_address as *const () as usize,
            node_get_local_host_addresses as *const () as usize,
            node_set_app_desc as *const () as usize,
            node_host as *const () as usize,
            node_unimpl_send as *const () as usize,
            node_create_group as *const () as usize,
            node_destroy_group as *const () as usize,
            node_add_player_to_group as *const () as usize,
            node_remove_player_from_group as *const () as usize,
            node_set_group_info as *const () as usize,
            node_get_group_info as *const () as usize,
            node_enum_players_and_groups as *const () as usize,
            node_enum_group_members as *const () as usize,
            node_close as *const () as usize,
            node_destroy_peer as *const () as usize,
            node_return_buffer as *const () as usize,
            node_get_player_context as *const () as usize,
            node_get_group_context as *const () as usize,
            node_get_caps as *const () as usize,
            node_set_caps as *const () as usize,
            node_set_sp_caps as *const () as usize,
            node_get_sp_caps as *const () as usize,
            node_get_conn_info as *const () as usize,
            node_register_lobby as *const () as usize,
        ]
    })
}

// ============================================================================
// IDirectPlay8LobbiedApplication (12), IDirectPlay8LobbyClient (11), ThreadPool (8)
// ============================================================================

#[derive(Default)]
struct Lobby8State {
    initialized: bool,
    available: bool,
    status: DWORD,
    handler: usize,
    ctx: usize,
}

struct Lobby8Inner {
    iid: Guid,
    state: Mutex<Lobby8State>,
}
impl Drop for Lobby8Inner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PLobby8 = *mut ComObj<Lobby8Inner>;

unsafe extern "win64" fn lobby8_qi(this: PLobby8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return DPNERR_INVALIDOBJECT;
    }
    let iid = ComObj::inner(this).iid;
    qi_helper(this, riid, ppv, &[iid])
}

unsafe extern "win64" fn lapp_initialize(
    this: PLobby8,
    ctx: *mut c_void,
    pfn: usize,
    pconn: *mut DPNHANDLE,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if pfn == 0 { return DPNERR_INVALIDPARAM; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    st.ctx = ctx as usize;
    st.handler = pfn;
    if !pconn.is_null() { std::ptr::write_unaligned(pconn, 0); }
    DPN_OK
}

unsafe extern "win64" fn lclient_initialize(this: PLobby8, ctx: *mut c_void, pfn: usize, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if pfn == 0 { return DPNERR_INVALIDPARAM; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    st.ctx = ctx as usize;
    st.handler = pfn;
    DPN_OK
}

unsafe extern "win64" fn lapp_set_available(this: PLobby8, avail: BOOL, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).available = avail != 0;
    DPN_OK
}

unsafe extern "win64" fn lapp_update_status(this: PLobby8, _h: DPNHANDLE, status: DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).status = status;
    DPN_OK
}

unsafe extern "win64" fn lobby8_close(this: PLobby8, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).initialized = false;
    DPN_OK
}

unsafe extern "win64" fn lclient_enum_programs(
    this: PLobby8,
    _guid: *const Guid,
    _buf: *mut u8,
    psz: *mut DWORD,
    pitems: *mut DWORD,
    _fl: DWORD,
) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if psz.is_null() || pitems.is_null() { return DPNERR_INVALIDPOINTER; }
    std::ptr::write_unaligned(psz, 0);
    std::ptr::write_unaligned(pitems, 0);
    DPN_OK
}

unsafe extern "win64" fn lobby8_ok_2(this: PLobby8, _a: usize, _b: usize) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPN_OK
}

unsafe extern "win64" fn lobby8_unimpl_4(this: PLobby8, _a: usize, _b: usize, _c: usize, _d: usize) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPNERR_NOCONNECTION
}

fn lobbied_app_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            lobby8_qi as *const () as usize,
            com_add_ref::<Lobby8Inner> as *const () as usize,
            com_release::<Lobby8Inner> as *const () as usize,
            lapp_initialize as *const () as usize,
            lobby8_ok_2 as *const () as usize,       // RegisterProgram
            lobby8_ok_2 as *const () as usize,       // UnRegisterProgram
            lobby8_unimpl_4 as *const () as usize,   // Send
            lapp_set_available as *const () as usize,
            lapp_update_status as *const () as usize,
            lobby8_close as *const () as usize,
            lobby8_unimpl_4 as *const () as usize,   // GetConnectionSettings
            lobby8_ok_2 as *const () as usize,       // SetConnectionSettings
        ]
    })
}

fn lobby_client_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            lobby8_qi as *const () as usize,
            com_add_ref::<Lobby8Inner> as *const () as usize,
            com_release::<Lobby8Inner> as *const () as usize,
            lclient_initialize as *const () as usize,
            lclient_enum_programs as *const () as usize,
            lobby8_unimpl_4 as *const () as usize,   // ConnectApplication
            lobby8_unimpl_4 as *const () as usize,   // Send
            lobby8_ok_2 as *const () as usize,       // ReleaseApplication
            lobby8_close as *const () as usize,
            lobby8_unimpl_4 as *const () as usize,   // GetConnectionSettings
            lobby8_ok_2 as *const () as usize,       // SetConnectionSettings
        ]
    })
}

struct ThreadPoolState {
    initialized: bool,
    thread_count: DWORD,
    handler: usize,
    ctx: usize,
}

struct ThreadPoolInner {
    state: Mutex<ThreadPoolState>,
}
impl Drop for ThreadPoolInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PThreadPool = *mut ComObj<ThreadPoolInner>;

unsafe extern "win64" fn tp_qi(this: PThreadPool, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDIRECTPLAY8_THREADPOOL])
}

unsafe extern "win64" fn tp_initialize(this: PThreadPool, ctx: *mut c_void, pfn: usize, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized { return DPNERR_ALREADYINITIALIZED; }
    st.initialized = true;
    st.ctx = ctx as usize;
    st.handler = pfn;
    DPN_OK
}

unsafe extern "win64" fn tp_close(this: PThreadPool, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = false;
    DPN_OK
}

unsafe extern "win64" fn tp_get_thread_count(this: PThreadPool, _proc: DWORD, out: *mut DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    if out.is_null() { return DPNERR_INVALIDPOINTER; }
    let n = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).thread_count;
    std::ptr::write_unaligned(out, n);
    DPN_OK
}

unsafe extern "win64" fn tp_set_thread_count(this: PThreadPool, _proc: DWORD, count: DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).thread_count = count;
    DPN_OK
}

unsafe extern "win64" fn tp_do_work(this: PThreadPool, _slice: DWORD, _fl: DWORD) -> HRESULT {
    if this.is_null() { return DPNERR_INVALIDOBJECT; }
    DPN_OK
}

fn threadpool_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tp_qi as *const () as usize,
            com_add_ref::<ThreadPoolInner> as *const () as usize,
            com_release::<ThreadPoolInner> as *const () as usize,
            tp_initialize as *const () as usize,
            tp_close as *const () as usize,
            tp_get_thread_count as *const () as usize,
            tp_set_thread_count as *const () as usize,
            tp_do_work as *const () as usize,
        ]
    })
}

// ============================================================================
// Factory & Object Creation
// ============================================================================

#[derive(Clone, Copy)]
enum Dp8Class {
    Peer,
    Client,
    Server,
    Address,
    LobbiedApp,
    LobbyClient,
    ThreadPool,
}

unsafe fn create_dp8_object(kind: Dp8Class, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    match kind {
        Dp8Class::Address => {
            let obj = AddressObj::new();
            let hr = AddressObj::qi(obj, riid, ppv);
            AddressObj::release(obj);
            hr
        }
        Dp8Class::Peer => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                dp8_peer_vtbl(),
                Dp8NodeInner { iid: IID_IDIRECTPLAY8_PEER, state: Mutex::new(Dp8NodeState::default()) },
            );
            let hr = node_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        Dp8Class::Client => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                dp8_client_vtbl(),
                Dp8NodeInner { iid: IID_IDIRECTPLAY8_CLIENT, state: Mutex::new(Dp8NodeState::default()) },
            );
            let hr = node_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        Dp8Class::Server => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                dp8_server_vtbl(),
                Dp8NodeInner { iid: IID_IDIRECTPLAY8_SERVER, state: Mutex::new(Dp8NodeState::default()) },
            );
            let hr = node_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        Dp8Class::LobbiedApp => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                lobbied_app_vtbl(),
                Lobby8Inner { iid: IID_IDIRECTPLAY8_LOBBIED_APP, state: Mutex::new(Lobby8State::default()) },
            );
            let hr = lobby8_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        Dp8Class::LobbyClient => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                lobby_client_vtbl(),
                Lobby8Inner { iid: IID_IDIRECTPLAY8_LOBBY_CLIENT, state: Mutex::new(Lobby8State::default()) },
            );
            let hr = lobby8_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        Dp8Class::ThreadPool => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                threadpool_vtbl(),
                ThreadPoolInner {
                    state: Mutex::new(ThreadPoolState {
                        initialized: false,
                        thread_count: 1,
                        handler: 0,
                        ctx: 0,
                    }),
                },
            );
            let hr = tp_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}

struct Dp8CFInner {
    kind: Dp8Class,
}
type PDp8CF = *mut ComObj<Dp8CFInner>;

unsafe extern "win64" fn dp8cf_qi(this: PDp8CF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn dp8cf_create_instance(
    this: PDp8CF,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_dp8_object(ComObj::inner(this).kind, riid, ppv)
}

unsafe extern "win64" fn dp8cf_lock_server(_this: PDp8CF, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn dp8cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dp8cf_qi as *const () as usize,
            com_add_ref::<Dp8CFInner> as *const () as usize,
            com_release::<Dp8CFInner> as *const () as usize,
            dp8cf_create_instance as *const () as usize,
            dp8cf_lock_server as *const () as usize,
        ]
    })
}

// ============================================================================
// DLL Exports (dpnet.dll)
// ============================================================================

pub unsafe extern "win64" fn DirectPlay8Create(
    lp_guid: *const Guid,
    ppv_int: *mut *mut c_void,
    punk_outer: *mut c_void,
) -> HRESULT {
    if ppv_int.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_int);
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(id) = read_guid(lp_guid) else {
        return E_INVALIDARG;
    };
    if id == IID_IDIRECTPLAY8_CLIENT || id == CLSID_DIRECTPLAY8_CLIENT {
        create_dp8_object(Dp8Class::Client, &IID_IDIRECTPLAY8_CLIENT, ppv_int)
    } else if id == IID_IDIRECTPLAY8_SERVER || id == CLSID_DIRECTPLAY8_SERVER {
        create_dp8_object(Dp8Class::Server, &IID_IDIRECTPLAY8_SERVER, ppv_int)
    } else if id == IID_IDIRECTPLAY8_PEER || id == CLSID_DIRECTPLAY8_PEER {
        create_dp8_object(Dp8Class::Peer, &IID_IDIRECTPLAY8_PEER, ppv_int)
    } else if id == IID_IDIRECTPLAY8_ADDRESS || id == CLSID_DIRECTPLAY8_ADDRESS {
        create_dp8_object(Dp8Class::Address, &IID_IDIRECTPLAY8_ADDRESS, ppv_int)
    } else if id == IID_IDIRECTPLAY8_ADDRESS_IP {
        create_dp8_object(Dp8Class::Address, &IID_IDIRECTPLAY8_ADDRESS_IP, ppv_int)
    } else if id == IID_IDIRECTPLAY8_LOBBIED_APP || id == CLSID_DIRECTPLAY8_LOBBIED_APP {
        create_dp8_object(Dp8Class::LobbiedApp, &IID_IDIRECTPLAY8_LOBBIED_APP, ppv_int)
    } else if id == IID_IDIRECTPLAY8_LOBBY_CLIENT || id == CLSID_DIRECTPLAY8_LOBBY_CLIENT {
        create_dp8_object(Dp8Class::LobbyClient, &IID_IDIRECTPLAY8_LOBBY_CLIENT, ppv_int)
    } else if id == IID_IDIRECTPLAY8_THREADPOOL || id == CLSID_DIRECTPLAY8_THREADPOOL {
        create_dp8_object(Dp8Class::ThreadPool, &IID_IDIRECTPLAY8_THREADPOOL, ppv_int)
    } else {
        E_INVALIDARG
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    let kind = if clsid == CLSID_DIRECTPLAY8_PEER {
        Dp8Class::Peer
    } else if clsid == CLSID_DIRECTPLAY8_CLIENT {
        Dp8Class::Client
    } else if clsid == CLSID_DIRECTPLAY8_SERVER {
        Dp8Class::Server
    } else if clsid == CLSID_DIRECTPLAY8_ADDRESS {
        Dp8Class::Address
    } else if clsid == CLSID_DIRECTPLAY8_LOBBIED_APP {
        Dp8Class::LobbiedApp
    } else if clsid == CLSID_DIRECTPLAY8_LOBBY_CLIENT {
        Dp8Class::LobbyClient
    } else if clsid == CLSID_DIRECTPLAY8_THREADPOOL {
        Dp8Class::ThreadPool
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(dp8cf_vtbl(), Dp8CFInner { kind });
    let hr = dp8cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 && ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vt = std::ptr::read_unaligned(obj as *const *const usize);
        let addr = std::ptr::read_unaligned(vt.add(slot));
        std::mem::transmute_copy(&addr)
    }

    unsafe extern "win64" fn dummy_dp8_handler(_ctx: *mut c_void, _id: DWORD, _msg: *mut c_void) -> HRESULT {
        S_OK
    }

    #[test]
    fn dpnet_address_url_components_and_ip_identity() {
        unsafe {
            let mut addr: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectPlay8Create(&IID_IDIRECTPLAY8_ADDRESS, &mut addr, std::ptr::null_mut()), DPN_OK);

            // Verify canonical IUnknown identity across IDirectPlay8Address & IDirectPlay8AddressIP.
            let mut addr_ip: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(addr, &IID_IDIRECTPLAY8_ADDRESS_IP, &mut addr_ip), S_OK);
            let mut u1: *mut c_void = std::ptr::null_mut();
            let mut u2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(addr, &IID_IUnknown, &mut u1), S_OK);
            assert_eq!(com_call_qi(addr_ip, &IID_IUnknown, &mut u2), S_OK);
            assert_eq!(u1, u2);
            com_call_release(u1);
            com_call_release(u2);

            let set_sp: unsafe extern "win64" fn(*mut c_void, *const Guid) -> HRESULT = vtbl_fn(addr, 13);
            let add_comp: unsafe extern "win64" fn(*mut c_void, *const u16, *const u8, DWORD, DWORD) -> HRESULT = vtbl_fn(addr, 18);
            let get_url_a: unsafe extern "win64" fn(*mut c_void, *mut u8, *mut DWORD) -> HRESULT = vtbl_fn(addr, 10);
            let build_url_a: unsafe extern "win64" fn(*mut c_void, *const u8) -> HRESULT = vtbl_fn(addr, 4);
            let is_equal: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vtbl_fn(addr, 7);
            let get_sp: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT = vtbl_fn(addr, 11);

            assert_eq!(set_sp(addr, &CLSID_DP8SP_TCPIP), DPN_OK);
            let k_host: Vec<u16> = "hostname\0".encode_utf16().collect();
            let v_host: Vec<u16> = "192.168.1.10\0".encode_utf16().collect();
            assert_eq!(add_comp(addr, k_host.as_ptr(), v_host.as_ptr() as *const u8, (v_host.len() * 2) as DWORD, DPNA_DATATYPE_STRING), DPN_OK);
            let k_port: Vec<u16> = "port\0".encode_utf16().collect();
            let port_val: DWORD = 6073;
            assert_eq!(add_comp(addr, k_port.as_ptr(), (&port_val as *const DWORD) as *const u8, 4, DPNA_DATATYPE_DWORD), DPN_OK);

            let mut url_len = 0u32;
            assert_eq!(get_url_a(addr, std::ptr::null_mut(), &mut url_len), DPNERR_BUFFERTOOSMALL);
            let mut url_buf = vec![0u8; url_len as usize];
            assert_eq!(get_url_a(addr, url_buf.as_mut_ptr(), &mut url_len), DPN_OK);
            let url_str = crate::strings::from_ansi(url_buf.as_ptr());
            assert!(url_str.starts_with("x-directplay:/"));
            assert!(url_str.contains("hostname=192.168.1.10"));
            assert!(url_str.contains("port=6073"));

            // Parse URL back into a second address and verify equality.
            let mut addr2: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectPlay8Create(&IID_IDIRECTPLAY8_ADDRESS, &mut addr2, std::ptr::null_mut()), DPN_OK);
            assert_eq!(build_url_a(addr2, url_buf.as_ptr()), DPN_OK);
            assert_eq!(is_equal(addr, addr2), DPNSUCCESS_EQUAL);
            let mut sp_out = Guid::ZERO;
            assert_eq!(get_sp(addr2, &mut sp_out), DPN_OK);
            assert_eq!(sp_out, CLSID_DP8SP_TCPIP);

            // Check IDirectPlay8AddressIP::GetAddress.
            let get_addr: unsafe extern "win64" fn(*mut c_void, *mut u16, *mut DWORD, *mut u16) -> HRESULT = vtbl_fn(addr_ip, 8);
            let mut hbuf = [0u16; 32];
            let mut hlen = 32u32;
            let mut out_port = 0u16;
            assert_eq!(get_addr(addr_ip, hbuf.as_mut_ptr(), &mut hlen, &mut out_port), DPN_OK);
            assert_eq!(out_port, 6073);
            assert_eq!(crate::strings::read_wide_z(hbuf.as_ptr(), 32), "192.168.1.10");

            com_call_release(addr_ip);
            com_call_release(addr2);
            com_call_release(addr);
        }
    }

    #[test]
    fn dpnet_peer_server_client_and_threadpool() {
        unsafe {
            // Peer via DllGetClassObject.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DIRECTPLAY8_PEER, &IID_IClassFactory, &mut cf), S_OK);
            let mut peer: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, (&IID_IDIRECTPLAY8_PEER as *const Guid) as u64, (&mut peer as *mut *mut c_void) as u64),
                S_OK
            );
            com_call_release(cf);

            let init_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, usize, DWORD) -> HRESULT = vtbl_fn(peer, 3);
            let enum_sp: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid, *mut u8, *mut DWORD, *mut DWORD, DWORD) -> HRESULT = vtbl_fn(peer, 4);
            let host_fn: unsafe extern "win64" fn(*mut c_void, *const DpnApplicationDesc, *mut *mut c_void, DWORD, *const c_void, *const c_void, *mut c_void, DWORD) -> HRESULT = vtbl_fn(peer, 9);
            let get_desc: unsafe extern "win64" fn(*mut c_void, *mut u8, *mut DWORD, DWORD) -> HRESULT = vtbl_fn(peer, 10);

            assert_eq!(init_fn(peer, std::ptr::null_mut(), dummy_dp8_handler as *const () as usize, 0), DPN_OK);
            let mut sp_sz = 0u32;
            let mut sp_cnt = 0u32;
            assert_eq!(enum_sp(peer, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), &mut sp_sz, &mut sp_cnt, 0), DPNERR_BUFFERTOOSMALL);
            assert_eq!(sp_cnt, 1);
            let mut sp_buf = vec![0u8; sp_sz as usize];
            assert_eq!(enum_sp(peer, std::ptr::null(), std::ptr::null(), sp_buf.as_mut_ptr(), &mut sp_sz, &mut sp_cnt, 0), DPN_OK);
            let info = std::ptr::read_unaligned(sp_buf.as_ptr() as *const DpnServiceProviderInfo);
            assert_eq!(info.guid, CLSID_DP8SP_TCPIP);

            let mut sname: Vec<u16> = "Match\0".encode_utf16().collect();
            let app_desc = DpnApplicationDesc {
                dw_size: std::mem::size_of::<DpnApplicationDesc>() as DWORD,
                dw_flags: 0,
                guid_instance: Guid::ZERO,
                guid_application: CLSID_DIRECTPLAY8_PEER,
                dw_max_players: 16,
                dw_current_players: 0,
                pwsz_session_name: sname.as_mut_ptr(),
                pwsz_password: std::ptr::null_mut(),
                pv_reserved_data: std::ptr::null_mut(),
                dw_reserved_data_size: 0,
                _pad0: 0,
                pv_application_reserved_data: std::ptr::null_mut(),
                dw_application_reserved_data_size: 0,
                _pad1: 0,
            };
            assert_eq!(host_fn(peer, &app_desc, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), 0), DPN_OK);
            let mut dsz = 0u32;
            assert_eq!(get_desc(peer, std::ptr::null_mut(), &mut dsz, 0), DPNERR_BUFFERTOOSMALL);
            let mut dbuf = vec![0u8; dsz as usize];
            assert_eq!(get_desc(peer, dbuf.as_mut_ptr(), &mut dsz, 0), DPN_OK);
            let got = std::ptr::read_unaligned(dbuf.as_ptr() as *const DpnApplicationDesc);
            assert_eq!(crate::strings::read_wide_z(got.pwsz_session_name, 64), "Match");

            com_call_release(peer);

            // ThreadPool
            let mut tp: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectPlay8Create(&IID_IDIRECTPLAY8_THREADPOOL, &mut tp, std::ptr::null_mut()), DPN_OK);
            let set_tc: unsafe extern "win64" fn(*mut c_void, DWORD, DWORD, DWORD) -> HRESULT = vtbl_fn(tp, 6);
            let get_tc: unsafe extern "win64" fn(*mut c_void, DWORD, *mut DWORD, DWORD) -> HRESULT = vtbl_fn(tp, 5);
            assert_eq!(set_tc(tp, 0, 4, 0), DPN_OK);
            let mut tc = 0u32;
            assert_eq!(get_tc(tp, 0, &mut tc, 0), DPN_OK);
            assert_eq!(tc, 4);
            com_call_release(tp);
        }
    }
}
