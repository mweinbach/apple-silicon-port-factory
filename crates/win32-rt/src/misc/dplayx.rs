// Ported from Wine 11.23 dlls/dplayx/, include/dplay.h, and include/dplobby.h (LGPL-2.1-or-later)

//! `dplayx.dll`: DirectPlay 1–4 and DirectPlayLobby 1–3 runtime.
//!
//! Exports `DirectPlayCreate` (1), `DirectPlayEnumerateA` (2),
//! `DirectPlayEnumerateW` (3), `DirectPlayLobbyCreateA` (4),
//! `DirectPlayLobbyCreateW` (5), `gdwDPlaySPRefCount` (6),
//! `DirectPlayEnumerate` (9), `DllGetClassObject`, `DllCanUnloadNow`,
//! `DllRegisterServer`, and `DllUnregisterServer`.
//!
//! Provides multi-interface COM objects with canonical `IUnknown` identity:
//! - `IDirectPlay` (25 slots), `IDirectPlay2`/`3`/`4` (53 slots, Unicode),
//!   and `IDirectPlay2A`/`3A`/`4A` (53 slots, ANSI) with session, player,
//!   group, address, and local message queue state.
//! - `IDirectPlayLobby`/`2`/`3` (19 slots, Unicode) and
//!   `IDirectPlayLobbyA`/`2A`/`3A` (19 slots, ANSI) with real `DPADDRESS`
//!   encoding/parsing (`CreateAddress`, `CreateCompoundAddress`, `EnumAddress`),
//!   application registry, connection settings, and lobby messaging.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE,
    HRESULT, S_FALSE, S_OK,
};

#[allow(non_upper_case_globals)]
pub static gdwDPlaySPRefCount: AtomicU32 = AtomicU32::new(0);

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "gdwDPlaySPRefCount",
    ptr: crate::Ptr(&gdwDPlaySPRefCount as *const AtomicU32 as *const ()),
}];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DirectPlayCreate"),
    (2, "DirectPlayEnumerateA"),
    (3, "DirectPlayEnumerateW"),
    (4, "DirectPlayLobbyCreateA"),
    (5, "DirectPlayLobbyCreateW"),
    (6, "gdwDPlaySPRefCount"),
    (9, "DirectPlayEnumerate"),
];

// ============================================================================
// GUIDs, Constants & Structures (dplay.h / dplobby.h)
// ============================================================================

pub const CLSID_DIRECTPLAY: Guid = guid("d1eb6d20-8923-11d0-9d97-00a0c90a43cb");
pub const CLSID_DIRECTPLAY_LOBBY: Guid = guid("2fe8f810-b2a5-11d0-a787-0000f803abfc");

pub const IID_IDIRECTPLAY: Guid = guid("5454e9a0-db65-11ce-921c-00aa006c4972");
pub const IID_IDIRECTPLAY2: Guid = guid("2b74f7c0-9154-11cf-a9cd-00aa006886e3");
pub const IID_IDIRECTPLAY2A: Guid = guid("9d460580-a822-11cf-960c-0080c7534e82");
pub const IID_IDIRECTPLAY3: Guid = guid("133efe40-32dc-11d0-9cfb-00a0c90a43cb");
pub const IID_IDIRECTPLAY3A: Guid = guid("133efe41-32dc-11d0-9cfb-00a0c90a43cb");
pub const IID_IDIRECTPLAY4: Guid = guid("0ab1c530-4745-11d1-a7a1-0000f803abfc");
pub const IID_IDIRECTPLAY4A: Guid = guid("0ab1c531-4745-11d1-a7a1-0000f803abfc");

pub const IID_IDIRECTPLAY_LOBBY: Guid = guid("af465c71-9588-11cf-a020-00aa006157ac");
pub const IID_IDIRECTPLAY_LOBBYA: Guid = guid("26c66a70-b367-11cf-a024-00aa006157ac");
pub const IID_IDIRECTPLAY_LOBBY2: Guid = guid("0194c220-a303-11d0-9c4f-00a0c905425e");
pub const IID_IDIRECTPLAY_LOBBY2A: Guid = guid("1bb4af80-a303-11d0-9c4f-00a0c905425e");
pub const IID_IDIRECTPLAY_LOBBY3: Guid = guid("2db72490-652c-11d1-a7a8-0000f803abfc");
pub const IID_IDIRECTPLAY_LOBBY3A: Guid = guid("2db72491-652c-11d1-a7a8-0000f803abfc");

pub const DPSPGUID_TCPIP: Guid = guid("36e95ee0-8577-11cf-960c-0080c7534e82");
pub const DPSPGUID_IPX: Guid = guid("685bc400-9d2c-11cf-a9cd-00aa006886e3");
pub const DPSPGUID_SERIAL: Guid = guid("0f1d6860-88d9-11cf-9c4e-00a0c905425e");
pub const DPSPGUID_MODEM: Guid = guid("44eaa760-cb68-11cf-9c4e-00a0c905425e");

pub const DPAID_TOTALSIZE: Guid = guid("1318f560-912c-11d0-9daa-00a0c90a43cb");
pub const DPAID_SERVICEPROVIDER: Guid = guid("07d916c0-e0af-11cf-9c4e-00a0c905425e");
pub const DPAID_INET: Guid = guid("c4a54da0-e0af-11cf-9c4e-00a0c905425e");
pub const DPAID_INETW: Guid = guid("e63232a0-9dbf-11d0-9cc1-00a0c905425e");
pub const DPAID_INETPORT: Guid = guid("e4524541-8ea5-11d1-8a96-006097b01411");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

const fn make_dp_hresult(code: u32) -> HRESULT {
    (0x8000_0000u32 | (0x877u32 << 16) | code) as HRESULT
}

pub const DP_OK: HRESULT = S_OK;
pub const DPERR_ALREADYINITIALIZED: HRESULT = make_dp_hresult(5);
pub const DPERR_BUFFERTOOSMALL: HRESULT = make_dp_hresult(30);
pub const DPERR_GENERIC: HRESULT = E_FAIL;
pub const DPERR_INVALIDFLAGS: HRESULT = make_dp_hresult(120);
pub const DPERR_INVALIDOBJECT: HRESULT = make_dp_hresult(130);
pub const DPERR_INVALIDPARAMS: HRESULT = E_INVALIDARG;
pub const DPERR_INVALIDPLAYER: HRESULT = make_dp_hresult(150);
pub const DPERR_INVALIDGROUP: HRESULT = make_dp_hresult(155);
pub const DPERR_NOCONNECTION: HRESULT = make_dp_hresult(170);
pub const DPERR_NOMEMORY: HRESULT = E_OUTOFMEMORY;
pub const DPERR_NOMESSAGES: HRESULT = make_dp_hresult(190);
pub const DPERR_NOSESSIONS: HRESULT = make_dp_hresult(220);
pub const DPERR_UNAVAILABLE: HRESULT = make_dp_hresult(250);
pub const DPERR_UNSUPPORTED: HRESULT = E_NOTIMPL;
pub const DPERR_UNINITIALIZED: HRESULT = make_dp_hresult(320);
pub const DPERR_NOSERVICEPROVIDER: HRESULT = make_dp_hresult(1040);
pub const DPERR_NOTLOBBIED: HRESULT = make_dp_hresult(1070);
pub const DPERR_NOTREGISTERED: HRESULT = make_dp_hresult(1100);

pub type DPID = DWORD;

pub const DPID_SYSMSG: DPID = 0;
pub const DPID_ALLPLAYERS: DPID = 0;
pub const DPID_SERVERPLAYER: DPID = 1;

pub const DPOPEN_JOIN: DWORD = 0x0000_0001;
pub const DPOPEN_CREATE: DWORD = 0x0000_0002;
pub const DPPLAYERTYPE_GROUP: DWORD = 0;
pub const DPPLAYERTYPE_PLAYER: DWORD = 1;
pub const DPPLAYER_LOCAL: DWORD = 0x0000_0008;
pub const DPGROUP_LOCAL: DWORD = 0x0000_0008;
pub const DPSET_LOCAL: DWORD = 0x0000_0001;
pub const DPGET_LOCAL: DWORD = 0x0000_0001;
pub const DPRECEIVE_PEEK: DWORD = 0x0000_0008;
pub const DPRECEIVE_TOPLAYER: DWORD = 0x0000_0002;
pub const DPRECEIVE_FROMPLAYER: DWORD = 0x0000_0004;
pub const DPCAPS_ISHOST: DWORD = 0x0000_0002;
pub const DPCAPS_GUARANTEEDSUPPORTED: DWORD = 0x0000_0040;
pub const DPCAPS_GUARANTEEDOPTIMIZED: DWORD = 0x0000_0020;
pub const DPPLAYERCAPS_LOCAL: DWORD = 0x0000_0800;
pub const DPSYS_CHAT: DWORD = 0x0109;
pub const DPCONNECTION_DIRECTPLAY: DWORD = 0x0000_0001;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DpCaps {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub dw_max_buffer_size: DWORD,
    pub dw_max_queue_size: DWORD,
    pub dw_max_players: DWORD,
    pub dw_hundred_baud: DWORD,
    pub dw_latency: DWORD,
    pub dw_max_local_players: DWORD,
    pub dw_header_length: DWORD,
    pub dw_timeout: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpCaps>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpName {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub short_name: *mut c_void,
    pub long_name: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<DpName>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpSessionDesc {
    pub dw_size: DWORD,
    pub guid_session: Guid,
    pub dw_session: DWORD,
    pub dw_max_players: DWORD,
    pub dw_current_players: DWORD,
    pub dw_flags: DWORD,
    pub sz_session_name: [u8; 32],
    pub sz_user_field: [u8; 16],
    pub dw_reserved1: DWORD,
    pub sz_password: [u8; 16],
    pub dw_reserved2: DWORD,
    pub dw_user1: DWORD,
    pub dw_user2: DWORD,
    pub dw_user3: DWORD,
    pub dw_user4: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpSessionDesc>() == 124);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpSessionDesc2 {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub guid_instance: Guid,
    pub guid_application: Guid,
    pub dw_max_players: DWORD,
    pub dw_current_players: DWORD,
    pub session_name: *mut c_void,
    pub password: *mut c_void,
    pub dw_reserved1: DWORD,
    pub dw_reserved2: DWORD,
    pub dw_user1: DWORD,
    pub dw_user2: DWORD,
    pub dw_user3: DWORD,
    pub dw_user4: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpSessionDesc2>() == 88);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpAddress {
    pub guid_data_type: Guid,
    pub dw_data_size: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpAddress>() == 20);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpCompoundAddressElement {
    pub guid_data_type: Guid,
    pub dw_data_size: DWORD,
    pub _pad0: DWORD,
    pub lp_data: *const c_void,
}
const _: () = assert!(std::mem::size_of::<DpCompoundAddressElement>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DplConnection {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub lp_session_desc: *mut DpSessionDesc2,
    pub lp_player_name: *mut DpName,
    pub guid_sp: Guid,
    pub lp_address: *mut c_void,
    pub dw_address_size: DWORD,
    pub _pad0: DWORD,
}
const _: () = assert!(std::mem::size_of::<DplConnection>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpChat {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub message: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<DpChat>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DplAppInfo {
    pub dw_size: DWORD,
    pub guid_application: Guid,
    pub _pad0: DWORD,
    pub app_name: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<DplAppInfo>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpApplicationDesc {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub app_name: *mut c_void,
    pub guid_application: Guid,
    pub filename: *mut c_void,
    pub command_line: *mut c_void,
    pub path: *mut c_void,
    pub current_directory: *mut c_void,
    pub description_a: *mut u8,
    pub description_w: *mut u16,
}
const _: () = assert!(std::mem::size_of::<DpApplicationDesc>() == 80);

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Address Chunk Encoding & Parsing Helpers
// ============================================================================

fn build_dp_address_blob(elements: &[(Guid, Vec<u8>)]) -> Vec<u8> {
    let hdr_sz = std::mem::size_of::<DpAddress>();
    let total_chunk_sz = hdr_sz + 4;
    let mut body_sz = 0usize;
    for (_, data) in elements {
        body_sz += hdr_sz + data.len();
    }
    let total_sz = total_chunk_sz + body_sz;
    let mut out = Vec::with_capacity(total_sz);

    let write_chunk = |dst: &mut Vec<u8>, g: Guid, payload: &[u8]| {
        dst.extend_from_slice(&g.to_bytes());
        dst.extend_from_slice(&(payload.len() as DWORD).to_le_bytes());
        dst.extend_from_slice(payload);
    };

    write_chunk(&mut out, DPAID_TOTALSIZE, &(total_sz as DWORD).to_le_bytes());
    for (g, data) in elements {
        write_chunk(&mut out, *g, data);
    }
    out
}

fn parse_dp_address_chunks(blob: &[u8]) -> Result<Vec<(Guid, Vec<u8>)>, HRESULT> {
    let hdr_sz = std::mem::size_of::<DpAddress>();
    let mut off = 0usize;
    let mut chunks = Vec::new();
    while off < blob.len() {
        if blob.len() - off < hdr_sz {
            return Err(DPERR_INVALIDPARAMS);
        }
        let mut gb = [0u8; 16];
        gb.copy_from_slice(&blob[off..off + 16]);
        let g = Guid::from_bytes(gb);
        let sz = u32::from_le_bytes([blob[off + 16], blob[off + 17], blob[off + 18], blob[off + 19]])
            as usize;
        off += hdr_sz;
        if blob.len() - off < sz {
            return Err(DPERR_INVALIDPARAMS);
        }
        chunks.push((g, blob[off..off + sz].to_vec()));
        off += sz;
    }
    Ok(chunks)
}

unsafe fn read_dp_string(ptr: *const c_void, ansi: bool) -> String {
    if ptr.is_null() {
        return String::new();
    }
    if ansi {
        crate::strings::from_ansi(ptr as *const u8)
    } else {
        crate::strings::from_wide(ptr as *const u16)
    }
}

unsafe fn pack_dpname_into_buffer(
    short_name: &str,
    long_name: &str,
    ansi: bool,
    dst: *mut u8,
    pdw_size: *mut DWORD,
) -> HRESULT {
    if pdw_size.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let hdr_sz = std::mem::size_of::<DpName>();
    let (short_bytes, long_bytes): (Vec<u8>, Vec<u8>) = if ansi {
        let mut s = short_name.as_bytes().to_vec();
        s.push(0);
        let mut l = long_name.as_bytes().to_vec();
        l.push(0);
        (s, l)
    } else {
        let s: Vec<u8> = short_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let l: Vec<u8> = long_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        (s, l)
    };
    let needed = hdr_sz + short_bytes.len() + long_bytes.len();
    let cap = std::ptr::read_unaligned(pdw_size) as usize;
    std::ptr::write_unaligned(pdw_size, needed as DWORD);
    if dst.is_null() || cap < needed {
        return DPERR_BUFFERTOOSMALL;
    }
    let s_ptr = dst.add(hdr_sz);
    let l_ptr = s_ptr.add(short_bytes.len());
    std::ptr::copy_nonoverlapping(short_bytes.as_ptr(), s_ptr, short_bytes.len());
    std::ptr::copy_nonoverlapping(long_bytes.as_ptr(), l_ptr, long_bytes.len());
    let dpname = DpName {
        dw_size: hdr_sz as DWORD,
        dw_flags: 0,
        short_name: s_ptr as *mut c_void,
        long_name: l_ptr as *mut c_void,
    };
    std::ptr::write_unaligned(dst as *mut DpName, dpname);
    DP_OK
}

// ============================================================================
// DirectPlay 1–4 Multi-Interface COM Object
// ============================================================================

#[derive(Clone)]
struct DpPlayerRecord {
    id: DPID,
    short_name: String,
    long_name: String,
    flags: DWORD,
    #[allow(dead_code)]
    event_handle: usize,
    local_data: Vec<u8>,
    remote_data: Vec<u8>,
}

#[derive(Clone)]
struct DpGroupRecord {
    id: DPID,
    parent_id: DPID,
    owner_id: DPID,
    short_name: String,
    long_name: String,
    flags: DWORD,
    local_data: Vec<u8>,
    remote_data: Vec<u8>,
    members: Vec<DPID>,
    subgroups: Vec<DPID>,
}

#[derive(Clone)]
struct DpQueuedMsg {
    from: DPID,
    to: DPID,
    data: Vec<u8>,
}

#[derive(Clone)]
struct DpSessionState {
    flags: DWORD,
    guid_instance: Guid,
    guid_application: Guid,
    max_players: DWORD,
    session_name: String,
    password: String,
    user: [DWORD; 4],
    is_host: bool,
    new_players_enabled: bool,
}

struct DirectPlayState {
    sp_guid: Option<Guid>,
    connection_blob: Vec<u8>,
    session: Option<DpSessionState>,
    next_id: DPID,
    players: BTreeMap<DPID, DpPlayerRecord>,
    groups: BTreeMap<DPID, DpGroupRecord>,
    inbox: VecDeque<DpQueuedMsg>,
}

impl Default for DirectPlayState {
    fn default() -> Self {
        Self {
            sp_guid: None,
            connection_blob: Vec::new(),
            session: None,
            next_id: 2,
            players: BTreeMap::new(),
            groups: BTreeMap::new(),
            inbox: VecDeque::new(),
        }
    }
}

#[repr(C)]
struct DirectPlayObj {
    /// Offset 0: canonical `IUnknown` + `IDirectPlay2`/`3`/`4` (Unicode).
    vtbl_w: *const usize,
    /// Secondary: `IDirectPlay2A`/`3A`/`4A` (ANSI).
    vtbl_a: *const usize,
    /// Secondary: `IDirectPlay` (DirectPlay 1).
    vtbl_1: *const usize,
    refs: AtomicU32,
    state: Mutex<DirectPlayState>,
}

impl Drop for DirectPlayObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

const DP_OFF_A: usize = std::mem::offset_of!(DirectPlayObj, vtbl_a);
const DP_OFF_1: usize = std::mem::offset_of!(DirectPlayObj, vtbl_1);

impl DirectPlayObj {
    fn new() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            vtbl_w: dp4_w_vtbl(),
            vtbl_a: dp4_a_vtbl(),
            vtbl_1: dp1_vtbl(),
            refs: AtomicU32::new(1),
            state: Mutex::new(DirectPlayState::default()),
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

    unsafe fn qi(obj: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if obj.is_null() {
            return DPERR_INVALIDOBJECT;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let ptr = if iid == IID_IUnknown
            || iid == IID_IDIRECTPLAY2
            || iid == IID_IDIRECTPLAY3
            || iid == IID_IDIRECTPLAY4
        {
            &raw mut (*obj).vtbl_w as *mut c_void
        } else if iid == IID_IDIRECTPLAY2A || iid == IID_IDIRECTPLAY3A || iid == IID_IDIRECTPLAY4A {
            &raw mut (*obj).vtbl_a as *mut c_void
        } else if iid == IID_IDIRECTPLAY {
            &raw mut (*obj).vtbl_1 as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*obj).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, ptr);
        DP_OK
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

// --- Core shared DirectPlay implementation helpers ---

unsafe fn dp_initialize_impl(obj: *mut DirectPlayObj, lp_guid: *const Guid) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    let sp = read_guid(lp_guid).unwrap_or(DPSPGUID_TCPIP);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.sp_guid.is_some() {
        return DPERR_ALREADYINITIALIZED;
    }
    st.sp_guid = Some(sp);
    st.connection_blob = build_dp_address_blob(&[(DPAID_SERVICEPROVIDER, sp.to_bytes().to_vec())]);
    DP_OK
}

unsafe fn dp_initialize_connection_impl(
    obj: *mut DirectPlayObj,
    lp_conn: *const u8,
    dw_flags: DWORD,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if lp_conn.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    if dw_flags != 0 {
        return DPERR_INVALIDFLAGS;
    }
    // Peek DPAID_TotalSize chunk header (20 bytes + 4 bytes size) if present.
    let mut hdr_bytes = [0u8; 24];
    std::ptr::copy_nonoverlapping(lp_conn, hdr_bytes.as_mut_ptr(), 24);
    let mut g0 = [0u8; 16];
    g0.copy_from_slice(&hdr_bytes[0..16]);
    let first_guid = Guid::from_bytes(g0);
    let first_sz = u32::from_le_bytes([hdr_bytes[16], hdr_bytes[17], hdr_bytes[18], hdr_bytes[19]]);
    let blob_len = if first_guid == DPAID_TOTALSIZE && first_sz == 4 {
        let total = u32::from_le_bytes([hdr_bytes[20], hdr_bytes[21], hdr_bytes[22], hdr_bytes[23]])
            as usize;
        total.clamp(24, 64 * 1024)
    } else {
        24
    };
    let mut blob = vec![0u8; blob_len];
    std::ptr::copy_nonoverlapping(lp_conn, blob.as_mut_ptr(), blob_len);
    let mut sp_guid = DPSPGUID_TCPIP;
    if let Ok(chunks) = parse_dp_address_chunks(&blob) {
        for (g, d) in chunks {
            if g == DPAID_SERVICEPROVIDER && d.len() >= 16 {
                let mut gb = [0u8; 16];
                gb.copy_from_slice(&d[..16]);
                sp_guid = Guid::from_bytes(gb);
            }
        }
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.sp_guid.is_some() {
        return DPERR_ALREADYINITIALIZED;
    }
    st.sp_guid = Some(sp_guid);
    st.connection_blob = blob;
    DP_OK
}

unsafe fn dp_close_impl(obj: *mut DirectPlayObj) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.session = None;
    st.players.clear();
    st.groups.clear();
    st.inbox.clear();
    DP_OK
}

unsafe fn dp_open_impl(obj: *mut DirectPlayObj, lpsd: *mut DpSessionDesc2, dw_flags: DWORD, ansi: bool) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if lpsd.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let mut sd = std::ptr::read_unaligned(lpsd);
    if sd.dw_size != std::mem::size_of::<DpSessionDesc2>() as DWORD {
        return DPERR_INVALIDPARAMS;
    }
    let sname = read_dp_string(sd.session_name, ansi);
    let pwd = read_dp_string(sd.password, ansi);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.sp_guid.is_none() {
        st.sp_guid = Some(DPSPGUID_TCPIP);
    }
    let is_create = (dw_flags & DPOPEN_CREATE) != 0;
    if is_create && sd.guid_instance == Guid::ZERO {
        sd.guid_instance = Guid::from_bytes(crate::misc::new_guid());
        std::ptr::write_unaligned(lpsd, sd);
    }
    st.session = Some(DpSessionState {
        flags: sd.dw_flags,
        guid_instance: sd.guid_instance,
        guid_application: sd.guid_application,
        max_players: sd.dw_max_players,
        session_name: sname,
        password: pwd,
        user: [sd.dw_user1, sd.dw_user2, sd.dw_user3, sd.dw_user4],
        is_host: is_create,
        new_players_enabled: true,
    });
    DP_OK
}

unsafe fn dp_create_player_impl(
    obj: *mut DirectPlayObj,
    lpid_player: *mut DPID,
    lp_name: *const DpName,
    h_event: HANDLE,
    lp_data: *const u8,
    dw_data_size: DWORD,
    dw_flags: DWORD,
    ansi: bool,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if lpid_player.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let (short_name, long_name) = if lp_name.is_null() {
        (String::new(), String::new())
    } else {
        let nm = std::ptr::read_unaligned(lp_name);
        (read_dp_string(nm.short_name, ansi), read_dp_string(nm.long_name, ansi))
    };
    let mut data = Vec::new();
    if dw_data_size > 0 {
        if lp_data.is_null() {
            return DPERR_INVALIDPARAMS;
        }
        let n = (dw_data_size as usize).min(1024 * 1024);
        data.resize(n, 0);
        std::ptr::copy_nonoverlapping(lp_data, data.as_mut_ptr(), n);
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(2);
    st.players.insert(
        id,
        DpPlayerRecord {
            id,
            short_name,
            long_name,
            flags: dw_flags | DPPLAYER_LOCAL,
            event_handle: h_event as usize,
            local_data: Vec::new(),
            remote_data: data,
        },
    );
    std::ptr::write_unaligned(lpid_player, id);
    DP_OK
}

unsafe fn dp_create_group_impl(
    obj: *mut DirectPlayObj,
    parent_id: DPID,
    lpid_group: *mut DPID,
    lp_name: *const DpName,
    lp_data: *const u8,
    dw_data_size: DWORD,
    dw_flags: DWORD,
    ansi: bool,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if lpid_group.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let (short_name, long_name) = if lp_name.is_null() {
        (String::new(), String::new())
    } else {
        let nm = std::ptr::read_unaligned(lp_name);
        (read_dp_string(nm.short_name, ansi), read_dp_string(nm.long_name, ansi))
    };
    let mut data = Vec::new();
    if dw_data_size > 0 {
        if lp_data.is_null() {
            return DPERR_INVALIDPARAMS;
        }
        let n = (dw_data_size as usize).min(1024 * 1024);
        data.resize(n, 0);
        std::ptr::copy_nonoverlapping(lp_data, data.as_mut_ptr(), n);
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if parent_id != 0 && !st.groups.contains_key(&parent_id) {
        return DPERR_INVALIDGROUP;
    }
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(2);
    st.groups.insert(
        id,
        DpGroupRecord {
            id,
            parent_id,
            owner_id: DPID_SERVERPLAYER,
            short_name,
            long_name,
            flags: dw_flags | DPGROUP_LOCAL,
            local_data: Vec::new(),
            remote_data: data,
            members: Vec::new(),
            subgroups: Vec::new(),
        },
    );
    if parent_id != 0 {
        if let Some(pg) = st.groups.get_mut(&parent_id) {
            pg.subgroups.push(id);
        }
    }
    std::ptr::write_unaligned(lpid_group, id);
    DP_OK
}

unsafe fn dp_send_impl(
    obj: *mut DirectPlayObj,
    id_from: DPID,
    id_to: DPID,
    lp_data: *const u8,
    dw_data_size: DWORD,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if dw_data_size > 0 && lp_data.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let n = (dw_data_size as usize).min(4 * 1024 * 1024);
    let mut payload = vec![0u8; n];
    if n > 0 {
        std::ptr::copy_nonoverlapping(lp_data, payload.as_mut_ptr(), n);
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if id_from != DPID_SYSMSG && !st.players.contains_key(&id_from) {
        return DPERR_INVALIDPLAYER;
    }
    st.inbox.push_back(DpQueuedMsg { from: id_from, to: id_to, data: payload });
    DP_OK
}

unsafe fn dp_receive_impl(
    obj: *mut DirectPlayObj,
    lpid_from: *mut DPID,
    lpid_to: *mut DPID,
    dw_flags: DWORD,
    lp_data: *mut u8,
    lpdw_data_size: *mut DWORD,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if lpdw_data_size.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let filter_from = if (dw_flags & DPRECEIVE_FROMPLAYER) != 0 && !lpid_from.is_null() {
        Some(std::ptr::read_unaligned(lpid_from))
    } else {
        None
    };
    let filter_to = if (dw_flags & DPRECEIVE_TOPLAYER) != 0 && !lpid_to.is_null() {
        Some(std::ptr::read_unaligned(lpid_to))
    } else {
        None
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let idx = st.inbox.iter().position(|m| {
        filter_from.map_or(true, |f| m.from == f) && filter_to.map_or(true, |t| m.to == t)
    });
    let Some(idx) = idx else {
        return DPERR_NOMESSAGES;
    };
    let cap = std::ptr::read_unaligned(lpdw_data_size) as usize;
    let needed = st.inbox[idx].data.len();
    std::ptr::write_unaligned(lpdw_data_size, needed as DWORD);
    if lp_data.is_null() || cap < needed {
        return DPERR_BUFFERTOOSMALL;
    }
    let msg = if (dw_flags & DPRECEIVE_PEEK) != 0 {
        st.inbox[idx].clone()
    } else {
        st.inbox.remove(idx).unwrap()
    };
    if !lpid_from.is_null() {
        std::ptr::write_unaligned(lpid_from, msg.from);
    }
    if !lpid_to.is_null() {
        std::ptr::write_unaligned(lpid_to, msg.to);
    }
    if !msg.data.is_empty() {
        std::ptr::copy_nonoverlapping(msg.data.as_ptr(), lp_data, msg.data.len());
    }
    DP_OK
}

unsafe fn dp_enum_connections_impl(
    obj: *mut DirectPlayObj,
    _lpguid_app: *const Guid,
    cb: usize,
    ctx: *mut c_void,
    _dw_flags: DWORD,
    ansi: bool,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if cb == 0 {
        return DPERR_INVALIDPARAMS;
    }
    let sp = DPSPGUID_TCPIP;
    let conn_blob = build_dp_address_blob(&[(DPAID_SERVICEPROVIDER, sp.to_bytes().to_vec())]);
    let name_str = "Internet TCP/IP Connection For DirectPlay";
    if ansi {
        let mut s = name_str.as_bytes().to_vec();
        s.push(0);
        let dpname = DpName {
            dw_size: std::mem::size_of::<DpName>() as DWORD,
            dw_flags: 0,
            short_name: s.as_mut_ptr() as *mut c_void,
            long_name: s.as_mut_ptr() as *mut c_void,
        };
        let _ = crate::call_guest8(
            cb,
            (&sp as *const Guid) as u64,
            conn_blob.as_ptr() as u64,
            conn_blob.len() as u64,
            (&dpname as *const DpName) as u64,
            DPCONNECTION_DIRECTPLAY as u64,
            ctx as u64,
            0,
            0,
        );
    } else {
        let mut w: Vec<u16> = name_str.encode_utf16().chain(std::iter::once(0)).collect();
        let dpname = DpName {
            dw_size: std::mem::size_of::<DpName>() as DWORD,
            dw_flags: 0,
            short_name: w.as_mut_ptr() as *mut c_void,
            long_name: w.as_mut_ptr() as *mut c_void,
        };
        let _ = crate::call_guest8(
            cb,
            (&sp as *const Guid) as u64,
            conn_blob.as_ptr() as u64,
            conn_blob.len() as u64,
            (&dpname as *const DpName) as u64,
            DPCONNECTION_DIRECTPLAY as u64,
            ctx as u64,
            0,
            0,
        );
    }
    DP_OK
}

unsafe fn dp_enum_players_or_groups_impl(
    obj: *mut DirectPlayObj,
    kind: DWORD,
    filter_group: Option<DPID>,
    cb: usize,
    ctx: *mut c_void,
    ansi: bool,
) -> HRESULT {
    if obj.is_null() {
        return DPERR_INVALIDOBJECT;
    }
    if cb == 0 {
        return DPERR_INVALIDPARAMS;
    }
    let items: Vec<(DPID, String, String, DWORD)> = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if kind == DPPLAYERTYPE_PLAYER {
            if let Some(gid) = filter_group {
                let Some(g) = st.groups.get(&gid) else {
                    return DPERR_INVALIDGROUP;
                };
                g.members
                    .iter()
                    .filter_map(|pid| st.players.get(pid))
                    .map(|p| (p.id, p.short_name.clone(), p.long_name.clone(), p.flags))
                    .collect()
            } else {
                st.players
                    .values()
                    .map(|p| (p.id, p.short_name.clone(), p.long_name.clone(), p.flags))
                    .collect()
            }
        } else if let Some(gid) = filter_group {
            let Some(g) = st.groups.get(&gid) else {
                return DPERR_INVALIDGROUP;
            };
            g.subgroups
                .iter()
                .filter_map(|sgid| st.groups.get(sgid))
                .map(|sg| (sg.id, sg.short_name.clone(), sg.long_name.clone(), sg.flags))
                .collect()
        } else {
            st.groups
                .values()
                .map(|g| (g.id, g.short_name.clone(), g.long_name.clone(), g.flags))
                .collect()
        }
    };
    // Invoke callbacks outside Mutex lock.
    for (id, short_s, long_s, flags) in items {
        let cont = if ansi {
            let mut sb = short_s.into_bytes();
            sb.push(0);
            let mut lb = long_s.into_bytes();
            lb.push(0);
            let nm = DpName {
                dw_size: std::mem::size_of::<DpName>() as DWORD,
                dw_flags: 0,
                short_name: sb.as_mut_ptr() as *mut c_void,
                long_name: lb.as_mut_ptr() as *mut c_void,
            };
            crate::call_guest8(
                cb,
                id as u64,
                kind as u64,
                (&nm as *const DpName) as u64,
                flags as u64,
                ctx as u64,
                0,
                0,
                0,
            ) as BOOL
        } else {
            let mut sw: Vec<u16> = short_s.encode_utf16().chain(std::iter::once(0)).collect();
            let mut lw: Vec<u16> = long_s.encode_utf16().chain(std::iter::once(0)).collect();
            let nm = DpName {
                dw_size: std::mem::size_of::<DpName>() as DWORD,
                dw_flags: 0,
                short_name: sw.as_mut_ptr() as *mut c_void,
                long_name: lw.as_mut_ptr() as *mut c_void,
            };
            crate::call_guest8(
                cb,
                id as u64,
                kind as u64,
                (&nm as *const DpName) as u64,
                flags as u64,
                ctx as u64,
                0,
                0,
                0,
            ) as BOOL
        };
        if cont == 0 {
            break;
        }
    }
    DP_OK
}

// --- Generic `IDirectPlay4` methods parameterized by (OFFSET, ANSI) ---

macro_rules! define_dp4_methods {
    ($mod_name:ident, $off:expr, $ansi:expr) => {
        mod $mod_name {
            use super::*;
            unsafe fn obj(this: *mut c_void) -> *mut DirectPlayObj {
                DirectPlayObj::from_off(this, $off)
            }
            pub unsafe extern "win64" fn qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                DirectPlayObj::qi(obj(this), riid, ppv)
            }
            pub unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
                DirectPlayObj::add_ref(obj(this))
            }
            pub unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
                DirectPlayObj::release(obj(this))
            }
            pub unsafe extern "win64" fn add_player_to_group(this: *mut c_void, id_group: DPID, id_player: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.players.contains_key(&id_player) { return DPERR_INVALIDPLAYER; }
                let Some(g) = st.groups.get_mut(&id_group) else { return DPERR_INVALIDGROUP; };
                if !g.members.contains(&id_player) { g.members.push(id_player); }
                DP_OK
            }
            pub unsafe extern "win64" fn close(this: *mut c_void) -> HRESULT {
                dp_close_impl(obj(this))
            }
            pub unsafe extern "win64" fn create_group(this: *mut c_void, lpid: *mut DPID, nm: *const DpName, data: *const u8, sz: DWORD, fl: DWORD) -> HRESULT {
                dp_create_group_impl(obj(this), 0, lpid, nm, data, sz, fl, $ansi)
            }
            pub unsafe extern "win64" fn create_player(this: *mut c_void, lpid: *mut DPID, nm: *const DpName, hev: HANDLE, data: *const u8, sz: DWORD, fl: DWORD) -> HRESULT {
                dp_create_player_impl(obj(this), lpid, nm, hev, data, sz, fl, $ansi)
            }
            pub unsafe extern "win64" fn delete_player_from_group(this: *mut c_void, id_group: DPID, id_player: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get_mut(&id_group) else { return DPERR_INVALIDGROUP; };
                g.members.retain(|&p| p != id_player);
                DP_OK
            }
            pub unsafe extern "win64" fn destroy_group(this: *mut c_void, id_group: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                if st.groups.remove(&id_group).is_some() { DP_OK } else { DPERR_INVALIDGROUP }
            }
            pub unsafe extern "win64" fn destroy_player(this: *mut c_void, id_player: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                if st.players.remove(&id_player).is_none() { return DPERR_INVALIDPLAYER; }
                for g in st.groups.values_mut() { g.members.retain(|&p| p != id_player); }
                DP_OK
            }
            pub unsafe extern "win64" fn enum_group_players(this: *mut c_void, id_group: DPID, _inst: *const Guid, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                dp_enum_players_or_groups_impl(obj(this), DPPLAYERTYPE_PLAYER, Some(id_group), cb, ctx, $ansi)
            }
            pub unsafe extern "win64" fn enum_groups(this: *mut c_void, _inst: *const Guid, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                dp_enum_players_or_groups_impl(obj(this), DPPLAYERTYPE_GROUP, None, cb, ctx, $ansi)
            }
            pub unsafe extern "win64" fn enum_players(this: *mut c_void, _inst: *const Guid, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                dp_enum_players_or_groups_impl(obj(this), DPPLAYERTYPE_PLAYER, None, cb, ctx, $ansi)
            }
            pub unsafe extern "win64" fn enum_sessions(this: *mut c_void, lpsd: *const DpSessionDesc2, _timeout: DWORD, cb: usize, _ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if lpsd.is_null() || cb == 0 { return DPERR_INVALIDPARAMS; }
                DP_OK
            }
            pub unsafe extern "win64" fn get_caps(this: *mut c_void, caps: *mut DpCaps, _fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if caps.is_null() { return DPERR_INVALIDPARAMS; }
                let cur = std::ptr::read_unaligned(caps);
                if cur.dw_size != std::mem::size_of::<DpCaps>() as DWORD { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let host_flag = if st.session.as_ref().is_some_and(|s| s.is_host) { DPCAPS_ISHOST } else { 0 };
                std::ptr::write_unaligned(caps, DpCaps {
                    dw_size: std::mem::size_of::<DpCaps>() as DWORD,
                    dw_flags: DPCAPS_GUARANTEEDSUPPORTED | DPCAPS_GUARANTEEDOPTIMIZED | host_flag,
                    dw_max_buffer_size: 65_479,
                    dw_max_queue_size: 0,
                    dw_max_players: 65_536,
                    dw_hundred_baud: 0,
                    dw_latency: 50,
                    dw_max_local_players: 65_536,
                    dw_header_length: 20,
                    dw_timeout: 5_000,
                });
                DP_OK
            }
            pub unsafe extern "win64" fn get_group_data(this: *mut c_void, id_group: DPID, dst: *mut u8, psz: *mut DWORD, fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if psz.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get(&id_group) else { return DPERR_INVALIDGROUP; };
                let src = if (fl & DPGET_LOCAL) != 0 { &g.local_data } else { &g.remote_data };
                let cap = std::ptr::read_unaligned(psz) as usize;
                std::ptr::write_unaligned(psz, src.len() as DWORD);
                if cap < src.len() { return DPERR_BUFFERTOOSMALL; }
                if !src.is_empty() {
                    if dst.is_null() { return DPERR_INVALIDPARAMS; }
                    std::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
                }
                DP_OK
            }
            pub unsafe extern "win64" fn get_group_name(this: *mut c_void, id_group: DPID, dst: *mut u8, psz: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let (s, l) = {
                    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(g) = st.groups.get(&id_group) else { return DPERR_INVALIDGROUP; };
                    (g.short_name.clone(), g.long_name.clone())
                };
                pack_dpname_into_buffer(&s, &l, $ansi, dst, psz)
            }
            pub unsafe extern "win64" fn get_message_count(this: *mut c_void, id_player: DPID, out_cnt: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if out_cnt.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let cnt = if id_player == DPID_ALLPLAYERS {
                    st.inbox.len()
                } else {
                    if !st.players.contains_key(&id_player) { return DPERR_INVALIDPLAYER; }
                    st.inbox.iter().filter(|m| m.to == id_player || m.to == DPID_ALLPLAYERS).count()
                };
                std::ptr::write_unaligned(out_cnt, cnt as DWORD);
                DP_OK
            }
            pub unsafe extern "win64" fn get_player_address(this: *mut c_void, id_player: DPID, dst: *mut u8, psz: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if psz.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.players.contains_key(&id_player) { return DPERR_INVALIDPLAYER; }
                let blob = if st.connection_blob.is_empty() {
                    build_dp_address_blob(&[(DPAID_SERVICEPROVIDER, DPSPGUID_TCPIP.to_bytes().to_vec())])
                } else {
                    st.connection_blob.clone()
                };
                let cap = std::ptr::read_unaligned(psz) as usize;
                std::ptr::write_unaligned(psz, blob.len() as DWORD);
                if dst.is_null() || cap < blob.len() { return DPERR_BUFFERTOOSMALL; }
                std::ptr::copy_nonoverlapping(blob.as_ptr(), dst, blob.len());
                DP_OK
            }
            pub unsafe extern "win64" fn get_player_caps(this: *mut c_void, id_player: DPID, caps: *mut DpCaps, fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let exists = (*o).state.lock().unwrap_or_else(|e| e.into_inner()).players.contains_key(&id_player);
                if !exists { return DPERR_INVALIDPLAYER; }
                let hr = get_caps(this, caps, fl);
                if hr == DP_OK && !caps.is_null() {
                    let mut c = std::ptr::read_unaligned(caps);
                    c.dw_flags |= DPPLAYERCAPS_LOCAL;
                    std::ptr::write_unaligned(caps, c);
                }
                hr
            }
            pub unsafe extern "win64" fn get_player_data(this: *mut c_void, id_player: DPID, dst: *mut u8, psz: *mut DWORD, fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if psz.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(p) = st.players.get(&id_player) else { return DPERR_INVALIDPLAYER; };
                let src = if (fl & DPGET_LOCAL) != 0 { &p.local_data } else { &p.remote_data };
                let cap = std::ptr::read_unaligned(psz) as usize;
                std::ptr::write_unaligned(psz, src.len() as DWORD);
                if cap < src.len() { return DPERR_BUFFERTOOSMALL; }
                if !src.is_empty() {
                    if dst.is_null() { return DPERR_INVALIDPARAMS; }
                    std::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
                }
                DP_OK
            }
            pub unsafe extern "win64" fn get_player_name(this: *mut c_void, id_player: DPID, dst: *mut u8, psz: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let (s, l) = {
                    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(p) = st.players.get(&id_player) else { return DPERR_INVALIDPLAYER; };
                    (p.short_name.clone(), p.long_name.clone())
                };
                pack_dpname_into_buffer(&s, &l, $ansi, dst, psz)
            }
            pub unsafe extern "win64" fn get_session_desc(this: *mut c_void, dst: *mut u8, psz: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if psz.is_null() { return DPERR_INVALIDPARAMS; }
                let (sess, cur_players) = {
                    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(s) = st.session.clone() else { return DPERR_NOSESSIONS; };
                    (s, st.players.len() as DWORD)
                };
                let hdr_sz = std::mem::size_of::<DpSessionDesc2>();
                let (name_b, pwd_b): (Vec<u8>, Vec<u8>) = if $ansi {
                    let mut n = sess.session_name.into_bytes(); n.push(0);
                    let mut p = sess.password.into_bytes(); p.push(0);
                    (n, p)
                } else {
                    (
                        sess.session_name.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect(),
                        sess.password.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect(),
                    )
                };
                let needed = hdr_sz + name_b.len() + pwd_b.len();
                let cap = std::ptr::read_unaligned(psz) as usize;
                std::ptr::write_unaligned(psz, needed as DWORD);
                if dst.is_null() || cap < needed { return DPERR_BUFFERTOOSMALL; }
                let np = dst.add(hdr_sz);
                let pp = np.add(name_b.len());
                std::ptr::copy_nonoverlapping(name_b.as_ptr(), np, name_b.len());
                std::ptr::copy_nonoverlapping(pwd_b.as_ptr(), pp, pwd_b.len());
                let sd = DpSessionDesc2 {
                    dw_size: hdr_sz as DWORD,
                    dw_flags: sess.flags,
                    guid_instance: sess.guid_instance,
                    guid_application: sess.guid_application,
                    dw_max_players: sess.max_players,
                    dw_current_players: cur_players,
                    session_name: np as *mut c_void,
                    password: pp as *mut c_void,
                    dw_reserved1: 0,
                    dw_reserved2: 0,
                    dw_user1: sess.user[0],
                    dw_user2: sess.user[1],
                    dw_user3: sess.user[2],
                    dw_user4: sess.user[3],
                };
                std::ptr::write_unaligned(dst as *mut DpSessionDesc2, sd);
                DP_OK
            }
            pub unsafe extern "win64" fn initialize(this: *mut c_void, lp_guid: *const Guid) -> HRESULT {
                dp_initialize_impl(obj(this), lp_guid)
            }
            pub unsafe extern "win64" fn open(this: *mut c_void, lpsd: *mut DpSessionDesc2, fl: DWORD) -> HRESULT {
                dp_open_impl(obj(this), lpsd, fl, $ansi)
            }
            pub unsafe extern "win64" fn receive(this: *mut c_void, from: *mut DPID, to: *mut DPID, fl: DWORD, data: *mut u8, psz: *mut DWORD) -> HRESULT {
                dp_receive_impl(obj(this), from, to, fl, data, psz)
            }
            pub unsafe extern "win64" fn send(this: *mut c_void, from: DPID, to: DPID, _fl: DWORD, data: *const u8, sz: DWORD) -> HRESULT {
                dp_send_impl(obj(this), from, to, data, sz)
            }
            pub unsafe extern "win64" fn set_group_data(this: *mut c_void, id_group: DPID, data: *const u8, sz: DWORD, fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut v = Vec::new();
                if sz > 0 {
                    if data.is_null() { return DPERR_INVALIDPARAMS; }
                    let n = (sz as usize).min(1024 * 1024);
                    v.resize(n, 0);
                    std::ptr::copy_nonoverlapping(data, v.as_mut_ptr(), n);
                }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get_mut(&id_group) else { return DPERR_INVALIDGROUP; };
                if (fl & DPSET_LOCAL) != 0 { g.local_data = v; } else { g.remote_data = v; }
                DP_OK
            }
            pub unsafe extern "win64" fn set_group_name(this: *mut c_void, id_group: DPID, nm: *const DpName, _fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if nm.is_null() { return DPERR_INVALIDPARAMS; }
                let n = std::ptr::read_unaligned(nm);
                let s = read_dp_string(n.short_name, $ansi);
                let l = read_dp_string(n.long_name, $ansi);
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get_mut(&id_group) else { return DPERR_INVALIDGROUP; };
                g.short_name = s;
                g.long_name = l;
                DP_OK
            }
            pub unsafe extern "win64" fn set_player_data(this: *mut c_void, id_player: DPID, data: *const u8, sz: DWORD, fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut v = Vec::new();
                if sz > 0 {
                    if data.is_null() { return DPERR_INVALIDPARAMS; }
                    let n = (sz as usize).min(1024 * 1024);
                    v.resize(n, 0);
                    std::ptr::copy_nonoverlapping(data, v.as_mut_ptr(), n);
                }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(p) = st.players.get_mut(&id_player) else { return DPERR_INVALIDPLAYER; };
                if (fl & DPSET_LOCAL) != 0 { p.local_data = v; } else { p.remote_data = v; }
                DP_OK
            }
            pub unsafe extern "win64" fn set_player_name(this: *mut c_void, id_player: DPID, nm: *const DpName, _fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if nm.is_null() { return DPERR_INVALIDPARAMS; }
                let n = std::ptr::read_unaligned(nm);
                let s = read_dp_string(n.short_name, $ansi);
                let l = read_dp_string(n.long_name, $ansi);
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(p) = st.players.get_mut(&id_player) else { return DPERR_INVALIDPLAYER; };
                p.short_name = s;
                p.long_name = l;
                DP_OK
            }
            pub unsafe extern "win64" fn set_session_desc(this: *mut c_void, lpsd: *const DpSessionDesc2, _fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if lpsd.is_null() { return DPERR_INVALIDPARAMS; }
                let sd = std::ptr::read_unaligned(lpsd);
                let sname = read_dp_string(sd.session_name, $ansi);
                let pwd = read_dp_string(sd.password, $ansi);
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(sess) = st.session.as_mut() else { return DPERR_NOSESSIONS; };
                sess.flags = sd.dw_flags;
                sess.max_players = sd.dw_max_players;
                sess.session_name = sname;
                sess.password = pwd;
                sess.user = [sd.dw_user1, sd.dw_user2, sd.dw_user3, sd.dw_user4];
                DP_OK
            }
            // IDirectPlay3 methods (slots 32..46)
            pub unsafe extern "win64" fn add_group_to_group(this: *mut c_void, parent: DPID, child: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.groups.contains_key(&child) { return DPERR_INVALIDGROUP; }
                let Some(pg) = st.groups.get_mut(&parent) else { return DPERR_INVALIDGROUP; };
                if !pg.subgroups.contains(&child) { pg.subgroups.push(child); }
                if let Some(cg) = st.groups.get_mut(&child) { cg.parent_id = parent; }
                DP_OK
            }
            pub unsafe extern "win64" fn create_group_in_group(this: *mut c_void, parent: DPID, lpid: *mut DPID, nm: *const DpName, data: *const u8, sz: DWORD, fl: DWORD) -> HRESULT {
                dp_create_group_impl(obj(this), parent, lpid, nm, data, sz, fl, $ansi)
            }
            pub unsafe extern "win64" fn delete_group_from_group(this: *mut c_void, parent: DPID, child: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(pg) = st.groups.get_mut(&parent) else { return DPERR_INVALIDGROUP; };
                pg.subgroups.retain(|&g| g != child);
                if let Some(cg) = st.groups.get_mut(&child) {
                    if cg.parent_id == parent { cg.parent_id = 0; }
                }
                DP_OK
            }
            pub unsafe extern "win64" fn enum_connections(this: *mut c_void, app: *const Guid, cb: usize, ctx: *mut c_void, fl: DWORD) -> HRESULT {
                dp_enum_connections_impl(obj(this), app, cb, ctx, fl, $ansi)
            }
            pub unsafe extern "win64" fn enum_groups_in_group(this: *mut c_void, id_group: DPID, _inst: *const Guid, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                dp_enum_players_or_groups_impl(obj(this), DPPLAYERTYPE_GROUP, Some(id_group), cb, ctx, $ansi)
            }
            pub unsafe extern "win64" fn get_group_connection_settings(this: *mut c_void, _fl: DWORD, _id: DPID, _data: *mut u8, _psz: *mut DWORD) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DPERR_UNSUPPORTED
            }
            pub unsafe extern "win64" fn initialize_connection(this: *mut c_void, conn: *const u8, fl: DWORD) -> HRESULT {
                dp_initialize_connection_impl(obj(this), conn, fl)
            }
            pub unsafe extern "win64" fn secure_open(this: *mut c_void, lpsd: *const DpSessionDesc2, fl: DWORD, _sec: *const c_void, _cred: *const c_void) -> HRESULT {
                if lpsd.is_null() { return DPERR_INVALIDPARAMS; }
                let mut copy = std::ptr::read_unaligned(lpsd);
                dp_open_impl(obj(this), &mut copy, fl, $ansi)
            }
            pub unsafe extern "win64" fn send_chat_message(this: *mut c_void, from: DPID, to: DPID, _fl: DWORD, chat: *const DpChat) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if chat.is_null() { return DPERR_INVALIDPARAMS; }
                let c = std::ptr::read_unaligned(chat);
                let text = read_dp_string(c.message, $ansi);
                let mut payload = Vec::with_capacity(4 + text.len() + 1);
                payload.extend_from_slice(&DPSYS_CHAT.to_le_bytes());
                payload.extend_from_slice(text.as_bytes());
                payload.push(0);
                dp_send_impl(o, from, to, payload.as_ptr(), payload.len() as DWORD)
            }
            pub unsafe extern "win64" fn set_group_connection_settings(this: *mut c_void, _fl: DWORD, _id: DPID, _conn: *const DplConnection) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DPERR_UNSUPPORTED
            }
            pub unsafe extern "win64" fn start_session(this: *mut c_void, _fl: DWORD, id_group: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if !(*o).state.lock().unwrap_or_else(|e| e.into_inner()).groups.contains_key(&id_group) {
                    return DPERR_INVALIDGROUP;
                }
                DP_OK
            }
            pub unsafe extern "win64" fn get_group_flags(this: *mut c_void, id_group: DPID, out: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if out.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get(&id_group) else { return DPERR_INVALIDGROUP; };
                std::ptr::write_unaligned(out, g.flags);
                DP_OK
            }
            pub unsafe extern "win64" fn get_group_parent(this: *mut c_void, id_group: DPID, out: *mut DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if out.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get(&id_group) else { return DPERR_INVALIDGROUP; };
                std::ptr::write_unaligned(out, g.parent_id);
                DP_OK
            }
            pub unsafe extern "win64" fn get_player_account(this: *mut c_void, _id: DPID, _fl: DWORD, _data: *mut u8, _psz: *mut DWORD) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DPERR_UNSUPPORTED
            }
            pub unsafe extern "win64" fn get_player_flags(this: *mut c_void, id_player: DPID, out: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if out.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(p) = st.players.get(&id_player) else { return DPERR_INVALIDPLAYER; };
                std::ptr::write_unaligned(out, p.flags);
                DP_OK
            }
            // IDirectPlay4 methods (slots 47..52)
            pub unsafe extern "win64" fn get_group_owner(this: *mut c_void, id_group: DPID, out: *mut DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if out.is_null() { return DPERR_INVALIDPARAMS; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get(&id_group) else { return DPERR_INVALIDGROUP; };
                std::ptr::write_unaligned(out, g.owner_id);
                DP_OK
            }
            pub unsafe extern "win64" fn set_group_owner(this: *mut c_void, id_group: DPID, owner: DPID) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(g) = st.groups.get_mut(&id_group) else { return DPERR_INVALIDGROUP; };
                g.owner_id = owner;
                DP_OK
            }
            pub unsafe extern "win64" fn send_ex(
                this: *mut c_void,
                from: DPID,
                to: DPID,
                _fl: DWORD,
                data: *const u8,
                sz: DWORD,
                _priority: DWORD,
                _timeout: DWORD,
                _ctx: *mut c_void,
                msg_id: *mut DWORD,
            ) -> HRESULT {
                let hr = dp_send_impl(obj(this), from, to, data, sz);
                if hr == DP_OK && !msg_id.is_null() {
                    std::ptr::write_unaligned(msg_id, 0);
                }
                hr
            }
            pub unsafe extern "win64" fn get_message_queue(
                this: *mut c_void,
                id_from: DPID,
                id_to: DPID,
                _fl: DWORD,
                out_msgs: *mut DWORD,
                out_bytes: *mut DWORD,
            ) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let mut msgs = 0u32;
                let mut bytes = 0u32;
                for m in &st.inbox {
                    if (id_from == 0 || m.from == id_from) && (id_to == 0 || m.to == id_to) {
                        msgs = msgs.saturating_add(1);
                        bytes = bytes.saturating_add(m.data.len() as u32);
                    }
                }
                if !out_msgs.is_null() { std::ptr::write_unaligned(out_msgs, msgs); }
                if !out_bytes.is_null() { std::ptr::write_unaligned(out_bytes, bytes); }
                DP_OK
            }
            pub unsafe extern "win64" fn cancel_message(this: *mut c_void, _msg_id: DWORD, _fl: DWORD) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DP_OK
            }
            pub unsafe extern "win64" fn cancel_priority(this: *mut c_void, _min_p: DWORD, _max_p: DWORD, _fl: DWORD) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DP_OK
            }

            pub fn make_vtbl() -> [usize; 53] {
                [
                    qi as *const () as usize,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    add_player_to_group as *const () as usize,
                    close as *const () as usize,
                    create_group as *const () as usize,
                    create_player as *const () as usize,
                    delete_player_from_group as *const () as usize,
                    destroy_group as *const () as usize,
                    destroy_player as *const () as usize,
                    enum_group_players as *const () as usize,
                    enum_groups as *const () as usize,
                    enum_players as *const () as usize,
                    enum_sessions as *const () as usize,
                    get_caps as *const () as usize,
                    get_group_data as *const () as usize,
                    get_group_name as *const () as usize,
                    get_message_count as *const () as usize,
                    get_player_address as *const () as usize,
                    get_player_caps as *const () as usize,
                    get_player_data as *const () as usize,
                    get_player_name as *const () as usize,
                    get_session_desc as *const () as usize,
                    initialize as *const () as usize,
                    open as *const () as usize,
                    receive as *const () as usize,
                    send as *const () as usize,
                    set_group_data as *const () as usize,
                    set_group_name as *const () as usize,
                    set_player_data as *const () as usize,
                    set_player_name as *const () as usize,
                    set_session_desc as *const () as usize,
                    add_group_to_group as *const () as usize,
                    create_group_in_group as *const () as usize,
                    delete_group_from_group as *const () as usize,
                    enum_connections as *const () as usize,
                    enum_groups_in_group as *const () as usize,
                    get_group_connection_settings as *const () as usize,
                    initialize_connection as *const () as usize,
                    secure_open as *const () as usize,
                    send_chat_message as *const () as usize,
                    set_group_connection_settings as *const () as usize,
                    start_session as *const () as usize,
                    get_group_flags as *const () as usize,
                    get_group_parent as *const () as usize,
                    get_player_account as *const () as usize,
                    get_player_flags as *const () as usize,
                    get_group_owner as *const () as usize,
                    set_group_owner as *const () as usize,
                    send_ex as *const () as usize,
                    get_message_queue as *const () as usize,
                    cancel_message as *const () as usize,
                    cancel_priority as *const () as usize,
                ]
            }
        }
    };
}

define_dp4_methods!(dp4_w, 0, false);
define_dp4_methods!(dp4_a, DP_OFF_A, true);

fn dp4_w_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 53]> = OnceLock::new();
    register_vtable_once(&VTBL, dp4_w::make_vtbl)
}

fn dp4_a_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 53]> = OnceLock::new();
    register_vtable_once(&VTBL, dp4_a::make_vtbl)
}

// --- DirectPlay 1 (`IDirectPlay`, 25 slots) ---

mod dp1 {
    use super::*;
    unsafe fn obj(this: *mut c_void) -> *mut DirectPlayObj {
        DirectPlayObj::from_off(this, DP_OFF_1)
    }
    pub unsafe extern "win64" fn qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        DirectPlayObj::qi(obj(this), riid, ppv)
    }
    pub unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
        DirectPlayObj::add_ref(obj(this))
    }
    pub unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
        DirectPlayObj::release(obj(this))
    }
    pub unsafe extern "win64" fn add_player_to_group(this: *mut c_void, g: DPID, p: DPID) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::add_player_to_group(&raw mut (*o).vtbl_a as *mut c_void, g, p)
    }
    pub unsafe extern "win64" fn close(this: *mut c_void) -> HRESULT {
        dp_close_impl(obj(this))
    }
    pub unsafe extern "win64" fn create_player(this: *mut c_void, lpid: *mut DPID, friendly: *const u8, formal: *const u8, h_ev: *mut HANDLE) -> HRESULT {
        let nm = DpName {
            dw_size: std::mem::size_of::<DpName>() as DWORD,
            dw_flags: 0,
            short_name: friendly as *mut c_void,
            long_name: formal as *mut c_void,
        };
        let ev = if h_ev.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(h_ev) };
        dp_create_player_impl(obj(this), lpid, &nm, ev, std::ptr::null(), 0, 0, true)
    }
    pub unsafe extern "win64" fn create_group(this: *mut c_void, lpid: *mut DPID, friendly: *const u8, formal: *const u8) -> HRESULT {
        let nm = DpName {
            dw_size: std::mem::size_of::<DpName>() as DWORD,
            dw_flags: 0,
            short_name: friendly as *mut c_void,
            long_name: formal as *mut c_void,
        };
        dp_create_group_impl(obj(this), 0, lpid, &nm, std::ptr::null(), 0, 0, true)
    }
    pub unsafe extern "win64" fn delete_player_from_group(this: *mut c_void, g: DPID, p: DPID) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::delete_player_from_group(&raw mut (*o).vtbl_a as *mut c_void, g, p)
    }
    pub unsafe extern "win64" fn destroy_player(this: *mut c_void, p: DPID) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::destroy_player(&raw mut (*o).vtbl_a as *mut c_void, p)
    }
    pub unsafe extern "win64" fn destroy_group(this: *mut c_void, g: DPID) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::destroy_group(&raw mut (*o).vtbl_a as *mut c_void, g)
    }
    pub unsafe extern "win64" fn enable_new_players(this: *mut c_void, enable: BOOL) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = st.session.as_mut() {
            s.new_players_enabled = enable != 0;
        }
        DP_OK
    }
    unsafe fn enum_v1_list(items: Vec<(DPID, String, String, DWORD)>, cb: usize, ctx: *mut c_void) -> HRESULT {
        if cb == 0 { return DPERR_INVALIDPARAMS; }
        for (id, short_s, long_s, fl) in items {
            let mut sb = short_s.into_bytes(); sb.push(0);
            let mut lb = long_s.into_bytes(); lb.push(0);
            let cont = crate::call_guest8(cb, id as u64, sb.as_ptr() as u64, lb.as_ptr() as u64, fl as u64, ctx as u64, 0, 0, 0) as BOOL;
            if cont == 0 { break; }
        }
        DP_OK
    }
    pub unsafe extern "win64" fn enum_group_players(this: *mut c_void, gid: DPID, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        let items = {
            let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(g) = st.groups.get(&gid) else { return DPERR_INVALIDGROUP; };
            g.members.iter().filter_map(|pid| st.players.get(pid)).map(|p| (p.id, p.short_name.clone(), p.long_name.clone(), p.flags)).collect()
        };
        enum_v1_list(items, cb, ctx)
    }
    pub unsafe extern "win64" fn enum_groups(this: *mut c_void, _sess: DWORD, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        let items = {
            let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
            st.groups.values().map(|g| (g.id, g.short_name.clone(), g.long_name.clone(), g.flags)).collect()
        };
        enum_v1_list(items, cb, ctx)
    }
    pub unsafe extern "win64" fn enum_players(this: *mut c_void, _sess: DWORD, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        let items = {
            let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
            st.players.values().map(|p| (p.id, p.short_name.clone(), p.long_name.clone(), p.flags)).collect()
        };
        enum_v1_list(items, cb, ctx)
    }
    pub unsafe extern "win64" fn enum_sessions(this: *mut c_void, lpsd: *const DpSessionDesc, _timeout: DWORD, cb: usize, _ctx: *mut c_void, _fl: DWORD) -> HRESULT {
        if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
        if lpsd.is_null() || cb == 0 { return DPERR_INVALIDPARAMS; }
        DP_OK
    }
    pub unsafe extern "win64" fn get_caps(this: *mut c_void, caps: *mut DpCaps) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::get_caps(&raw mut (*o).vtbl_a as *mut c_void, caps, 0)
    }
    pub unsafe extern "win64" fn get_message_count(this: *mut c_void, id: DPID, out: *mut DWORD) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::get_message_count(&raw mut (*o).vtbl_a as *mut c_void, id, out)
    }
    pub unsafe extern "win64" fn get_player_caps(this: *mut c_void, id: DPID, caps: *mut DpCaps) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::get_player_caps(&raw mut (*o).vtbl_a as *mut c_void, id, caps, 0)
    }
    pub unsafe extern "win64" fn get_player_name(this: *mut c_void, id: DPID, friendly: *mut u8, friendly_sz: *mut DWORD, formal: *mut u8, formal_sz: *mut DWORD) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        let (s, l) = {
            let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(p) = st.players.get(&id) else { return DPERR_INVALIDPLAYER; };
            (p.short_name.clone(), p.long_name.clone())
        };
        if !friendly_sz.is_null() {
            let cap = std::ptr::read_unaligned(friendly_sz) as usize;
            std::ptr::write_unaligned(friendly_sz, (s.len() + 1) as DWORD);
            if !friendly.is_null() && cap > s.len() {
                std::ptr::copy_nonoverlapping(s.as_ptr(), friendly, s.len());
                *friendly.add(s.len()) = 0;
            }
        }
        if !formal_sz.is_null() {
            let cap = std::ptr::read_unaligned(formal_sz) as usize;
            std::ptr::write_unaligned(formal_sz, (l.len() + 1) as DWORD);
            if !formal.is_null() && cap > l.len() {
                std::ptr::copy_nonoverlapping(l.as_ptr(), formal, l.len());
                *formal.add(l.len()) = 0;
            }
        }
        DP_OK
    }
    pub unsafe extern "win64" fn initialize(this: *mut c_void, lp_guid: *const Guid) -> HRESULT {
        dp_initialize_impl(obj(this), lp_guid)
    }
    pub unsafe extern "win64" fn open(this: *mut c_void, lpsd: *mut DpSessionDesc) -> HRESULT {
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        if lpsd.is_null() { return DPERR_INVALIDPARAMS; }
        let sd = std::ptr::read_unaligned(lpsd);
        let name_end = sd.sz_session_name.iter().position(|&b| b == 0).unwrap_or(sd.sz_session_name.len());
        let pwd_end = sd.sz_password.iter().position(|&b| b == 0).unwrap_or(sd.sz_password.len());
        let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.sp_guid.is_none() { st.sp_guid = Some(DPSPGUID_TCPIP); }
        st.session = Some(DpSessionState {
            flags: sd.dw_flags,
            guid_instance: Guid::from_bytes(crate::misc::new_guid()),
            guid_application: sd.guid_session,
            max_players: sd.dw_max_players,
            session_name: String::from_utf8_lossy(&sd.sz_session_name[..name_end]).into_owned(),
            password: String::from_utf8_lossy(&sd.sz_password[..pwd_end]).into_owned(),
            user: [sd.dw_user1, sd.dw_user2, sd.dw_user3, sd.dw_user4],
            is_host: (sd.dw_flags & DPOPEN_CREATE) != 0,
            new_players_enabled: true,
        });
        DP_OK
    }
    pub unsafe extern "win64" fn receive(this: *mut c_void, from: *mut DPID, to: *mut DPID, fl: DWORD, data: *mut u8, psz: *mut DWORD) -> HRESULT {
        dp_receive_impl(obj(this), from, to, fl, data, psz)
    }
    pub unsafe extern "win64" fn save_session(this: *mut c_void, _name: *const u8) -> HRESULT {
        if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
        DPERR_UNSUPPORTED
    }
    pub unsafe extern "win64" fn send(this: *mut c_void, from: DPID, to: DPID, _fl: DWORD, data: *const u8, sz: DWORD) -> HRESULT {
        dp_send_impl(obj(this), from, to, data, sz)
    }
    pub unsafe extern "win64" fn set_player_name(this: *mut c_void, id: DPID, friendly: *const u8, formal: *const u8) -> HRESULT {
        let nm = DpName {
            dw_size: std::mem::size_of::<DpName>() as DWORD,
            dw_flags: 0,
            short_name: friendly as *mut c_void,
            long_name: formal as *mut c_void,
        };
        let o = obj(this);
        if o.is_null() { return DPERR_INVALIDOBJECT; }
        dp4_a::set_player_name(&raw mut (*o).vtbl_a as *mut c_void, id, &nm, 0)
    }
}

fn dp1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dp1::qi as *const () as usize,
            dp1::add_ref as *const () as usize,
            dp1::release as *const () as usize,
            dp1::add_player_to_group as *const () as usize,
            dp1::close as *const () as usize,
            dp1::create_player as *const () as usize,
            dp1::create_group as *const () as usize,
            dp1::delete_player_from_group as *const () as usize,
            dp1::destroy_player as *const () as usize,
            dp1::destroy_group as *const () as usize,
            dp1::enable_new_players as *const () as usize,
            dp1::enum_group_players as *const () as usize,
            dp1::enum_groups as *const () as usize,
            dp1::enum_players as *const () as usize,
            dp1::enum_sessions as *const () as usize,
            dp1::get_caps as *const () as usize,
            dp1::get_message_count as *const () as usize,
            dp1::get_player_caps as *const () as usize,
            dp1::get_player_name as *const () as usize,
            dp1::initialize as *const () as usize,
            dp1::open as *const () as usize,
            dp1::receive as *const () as usize,
            dp1::save_session as *const () as usize,
            dp1::send as *const () as usize,
            dp1::set_player_name as *const () as usize,
        ]
    })
}

// ============================================================================
// DirectPlayLobby 1–3 Multi-Interface COM Object
// ============================================================================

#[derive(Clone)]
struct RegisteredApp {
    guid: Guid,
    name: String,
    #[allow(dead_code)]
    filename: String,
    #[allow(dead_code)]
    command_line: String,
    #[allow(dead_code)]
    path: String,
    #[allow(dead_code)]
    current_dir: String,
}

#[derive(Clone)]
struct StoredConnSettings {
    flags: DWORD,
    guid_sp: Guid,
    session_flags: DWORD,
    guid_instance: Guid,
    guid_application: Guid,
    max_players: DWORD,
    session_name: String,
    password: String,
    player_short: String,
    player_long: String,
    address_blob: Vec<u8>,
}

#[derive(Default)]
struct LobbyState {
    apps: HashMap<Guid, RegisteredApp>,
    conn_settings: HashMap<DWORD, StoredConnSettings>,
    msg_queue: HashMap<DWORD, VecDeque<(DWORD, Vec<u8>)>>,
    msg_events: HashMap<DWORD, usize>,
}

#[repr(C)]
struct DirectPlayLobbyObj {
    /// Offset 0: canonical `IUnknown` + `IDirectPlayLobby`/`2`/`3` (Unicode).
    vtbl_w: *const usize,
    /// Secondary: `IDirectPlayLobbyA`/`2A`/`3A` (ANSI).
    vtbl_a: *const usize,
    refs: AtomicU32,
    state: Mutex<LobbyState>,
}

impl Drop for DirectPlayLobbyObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

const LOBBY_OFF_A: usize = std::mem::offset_of!(DirectPlayLobbyObj, vtbl_a);

impl DirectPlayLobbyObj {
    fn new() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            vtbl_w: dpl3_w_vtbl(),
            vtbl_a: dpl3_a_vtbl(),
            refs: AtomicU32::new(1),
            state: Mutex::new(LobbyState::default()),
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

    unsafe fn qi(obj: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if obj.is_null() {
            return DPERR_INVALIDOBJECT;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let ptr = if iid == IID_IUnknown
            || iid == IID_IDIRECTPLAY_LOBBY
            || iid == IID_IDIRECTPLAY_LOBBY2
            || iid == IID_IDIRECTPLAY_LOBBY3
        {
            &raw mut (*obj).vtbl_w as *mut c_void
        } else if iid == IID_IDIRECTPLAY_LOBBYA
            || iid == IID_IDIRECTPLAY_LOBBY2A
            || iid == IID_IDIRECTPLAY_LOBBY3A
        {
            &raw mut (*obj).vtbl_a as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*obj).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, ptr);
        DP_OK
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

unsafe fn dpl_create_compound_address_impl(
    elements: *const DpCompoundAddressElement,
    count: DWORD,
    lp_address: *mut u8,
    lpdw_address_size: *mut DWORD,
) -> HRESULT {
    if lpdw_address_size.is_null() || (count > 0 && elements.is_null()) {
        return DPERR_INVALIDPARAMS;
    }
    let mut list = Vec::with_capacity(count.min(64) as usize);
    for i in 0..count.min(64) as usize {
        let e = std::ptr::read_unaligned(elements.add(i));
        let mut data = Vec::new();
        if e.dw_data_size > 0 {
            if e.lp_data.is_null() {
                return DPERR_INVALIDPARAMS;
            }
            let n = (e.dw_data_size as usize).min(64 * 1024);
            data.resize(n, 0);
            std::ptr::copy_nonoverlapping(e.lp_data as *const u8, data.as_mut_ptr(), n);
        }
        list.push((e.guid_data_type, data));
    }
    let blob = build_dp_address_blob(&list);
    let cap = std::ptr::read_unaligned(lpdw_address_size) as usize;
    std::ptr::write_unaligned(lpdw_address_size, blob.len() as DWORD);
    if lp_address.is_null() || cap < blob.len() {
        return DPERR_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), lp_address, blob.len());
    DP_OK
}

unsafe fn dpl_enum_address_impl(
    cb: usize,
    lp_address: *const u8,
    dw_address_size: DWORD,
    ctx: *mut c_void,
) -> HRESULT {
    if cb == 0 || lp_address.is_null() || dw_address_size == 0 {
        return DPERR_INVALIDPARAMS;
    }
    let len = (dw_address_size as usize).min(1024 * 1024);
    let mut blob = vec![0u8; len];
    std::ptr::copy_nonoverlapping(lp_address, blob.as_mut_ptr(), len);
    let Ok(chunks) = parse_dp_address_chunks(&blob) else {
        return DPERR_INVALIDPARAMS;
    };
    for (g, data) in chunks {
        let cont = crate::call_guest8(
            cb,
            (&g as *const Guid) as u64,
            data.len() as u64,
            data.as_ptr() as u64,
            ctx as u64,
            0,
            0,
            0,
            0,
        ) as BOOL;
        if cont == 0 {
            break;
        }
    }
    DP_OK
}

macro_rules! define_dpl3_methods {
    ($mod_name:ident, $off:expr, $ansi:expr) => {
        mod $mod_name {
            use super::*;
            unsafe fn obj(this: *mut c_void) -> *mut DirectPlayLobbyObj {
                DirectPlayLobbyObj::from_off(this, $off)
            }
            pub unsafe extern "win64" fn qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                DirectPlayLobbyObj::qi(obj(this), riid, ppv)
            }
            pub unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
                DirectPlayLobbyObj::add_ref(obj(this))
            }
            pub unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
                DirectPlayLobbyObj::release(obj(this))
            }
            pub unsafe extern "win64" fn connect(this: *mut c_void, fl: DWORD, out_dp: *mut *mut c_void, outer: *mut c_void) -> HRESULT {
                let iid = if $ansi { &IID_IDIRECTPLAY2A } else { &IID_IDIRECTPLAY2 };
                connect_ex(this, fl, iid, out_dp, outer)
            }
            pub unsafe extern "win64" fn create_address(
                this: *mut c_void,
                guid_sp: *const Guid,
                guid_data_type: *const Guid,
                lp_data: *const u8,
                dw_data_size: DWORD,
                lp_address: *mut u8,
                lpdw_address_size: *mut DWORD,
            ) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                let (Some(sp), Some(dt)) = (read_guid(guid_sp), read_guid(guid_data_type)) else {
                    return DPERR_INVALIDPARAMS;
                };
                let sp_bytes = sp.to_bytes();
                let elems = [
                    DpCompoundAddressElement {
                        guid_data_type: DPAID_SERVICEPROVIDER,
                        dw_data_size: 16,
                        _pad0: 0,
                        lp_data: sp_bytes.as_ptr() as *const c_void,
                    },
                    DpCompoundAddressElement {
                        guid_data_type: dt,
                        dw_data_size,
                        _pad0: 0,
                        lp_data: lp_data as *const c_void,
                    },
                ];
                dpl_create_compound_address_impl(elems.as_ptr(), 2, lp_address, lpdw_address_size)
            }
            pub unsafe extern "win64" fn enum_address(this: *mut c_void, cb: usize, addr: *const u8, sz: DWORD, ctx: *mut c_void) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                dpl_enum_address_impl(cb, addr, sz, ctx)
            }
            pub unsafe extern "win64" fn enum_address_types(this: *mut c_void, cb: usize, guid_sp: *const Guid, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                if cb == 0 { return DPERR_INVALIDPARAMS; }
                let Some(sp) = read_guid(guid_sp) else { return DPERR_INVALIDPARAMS; };
                if sp != DPSPGUID_TCPIP { return DP_OK; }
                let types = if $ansi {
                    [DPAID_INET, DPAID_INETPORT]
                } else {
                    [DPAID_INETW, DPAID_INETPORT]
                };
                for dt in &types {
                    let cont = crate::call_guest8(cb, (dt as *const Guid) as u64, ctx as u64, 0, 0, 0, 0, 0, 0) as BOOL;
                    if cont == 0 { break; }
                }
                DP_OK
            }
            pub unsafe extern "win64" fn enum_local_applications(this: *mut c_void, cb: usize, ctx: *mut c_void, _fl: DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if cb == 0 { return DPERR_INVALIDPARAMS; }
                let apps: Vec<RegisteredApp> = {
                    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                    st.apps.values().cloned().collect()
                };
                for app in apps {
                    let cont = if $ansi {
                        let mut nb = app.name.into_bytes(); nb.push(0);
                        let info = DplAppInfo {
                            dw_size: std::mem::size_of::<DplAppInfo>() as DWORD,
                            guid_application: app.guid,
                            _pad0: 0,
                            app_name: nb.as_mut_ptr() as *mut c_void,
                        };
                        crate::call_guest8(cb, (&info as *const DplAppInfo) as u64, ctx as u64, 0, 0, 0, 0, 0, 0) as BOOL
                    } else {
                        let mut nw: Vec<u16> = app.name.encode_utf16().chain(std::iter::once(0)).collect();
                        let info = DplAppInfo {
                            dw_size: std::mem::size_of::<DplAppInfo>() as DWORD,
                            guid_application: app.guid,
                            _pad0: 0,
                            app_name: nw.as_mut_ptr() as *mut c_void,
                        };
                        crate::call_guest8(cb, (&info as *const DplAppInfo) as u64, ctx as u64, 0, 0, 0, 0, 0, 0) as BOOL
                    };
                    if cont == 0 { break; }
                }
                DP_OK
            }
            pub unsafe extern "win64" fn get_connection_settings(this: *mut c_void, app_id: DWORD, dst: *mut u8, psz: *mut DWORD) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if psz.is_null() { return DPERR_INVALIDPARAMS; }
                let saved = {
                    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(s) = st.conn_settings.get(&app_id).cloned() else {
                        return DPERR_NOTLOBBIED;
                    };
                    s
                };
                let conn_sz = std::mem::size_of::<DplConnection>();
                let sd_sz = std::mem::size_of::<DpSessionDesc2>();
                let nm_sz = std::mem::size_of::<DpName>();
                let enc = |s: &str| -> Vec<u8> {
                    if $ansi {
                        let mut b = s.as_bytes().to_vec(); b.push(0); b
                    } else {
                        s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
                    }
                };
                let sname_b = enc(&saved.session_name);
                let pwd_b = enc(&saved.password);
                let pshort_b = enc(&saved.player_short);
                let plong_b = enc(&saved.player_long);
                let needed = conn_sz + sd_sz + nm_sz + saved.address_blob.len() + sname_b.len() + pwd_b.len() + pshort_b.len() + plong_b.len();
                let cap = std::ptr::read_unaligned(psz) as usize;
                std::ptr::write_unaligned(psz, needed as DWORD);
                if dst.is_null() || cap < needed { return DPERR_BUFFERTOOSMALL; }

                let sd_ptr = dst.add(conn_sz);
                let nm_ptr = sd_ptr.add(sd_sz);
                let addr_ptr = nm_ptr.add(nm_sz);
                let sname_ptr = addr_ptr.add(saved.address_blob.len());
                let pwd_ptr = sname_ptr.add(sname_b.len());
                let pshort_ptr = pwd_ptr.add(pwd_b.len());
                let plong_ptr = pshort_ptr.add(pshort_b.len());

                if !saved.address_blob.is_empty() {
                    std::ptr::copy_nonoverlapping(saved.address_blob.as_ptr(), addr_ptr, saved.address_blob.len());
                }
                std::ptr::copy_nonoverlapping(sname_b.as_ptr(), sname_ptr, sname_b.len());
                std::ptr::copy_nonoverlapping(pwd_b.as_ptr(), pwd_ptr, pwd_b.len());
                std::ptr::copy_nonoverlapping(pshort_b.as_ptr(), pshort_ptr, pshort_b.len());
                std::ptr::copy_nonoverlapping(plong_b.as_ptr(), plong_ptr, plong_b.len());

                std::ptr::write_unaligned(sd_ptr as *mut DpSessionDesc2, DpSessionDesc2 {
                    dw_size: sd_sz as DWORD,
                    dw_flags: saved.session_flags,
                    guid_instance: saved.guid_instance,
                    guid_application: saved.guid_application,
                    dw_max_players: saved.max_players,
                    dw_current_players: 0,
                    session_name: sname_ptr as *mut c_void,
                    password: pwd_ptr as *mut c_void,
                    dw_reserved1: 0,
                    dw_reserved2: 0,
                    dw_user1: 0,
                    dw_user2: 0,
                    dw_user3: 0,
                    dw_user4: 0,
                });
                std::ptr::write_unaligned(nm_ptr as *mut DpName, DpName {
                    dw_size: nm_sz as DWORD,
                    dw_flags: 0,
                    short_name: pshort_ptr as *mut c_void,
                    long_name: plong_ptr as *mut c_void,
                });
                std::ptr::write_unaligned(dst as *mut DplConnection, DplConnection {
                    dw_size: conn_sz as DWORD,
                    dw_flags: saved.flags,
                    lp_session_desc: sd_ptr as *mut DpSessionDesc2,
                    lp_player_name: nm_ptr as *mut DpName,
                    guid_sp: saved.guid_sp,
                    lp_address: addr_ptr as *mut c_void,
                    dw_address_size: saved.address_blob.len() as DWORD,
                    _pad0: 0,
                });
                DP_OK
            }
            pub unsafe extern "win64" fn receive_lobby_message(
                this: *mut c_void,
                _fl: DWORD,
                app_id: DWORD,
                out_flags: *mut DWORD,
                dst: *mut u8,
                psz: *mut DWORD,
            ) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if psz.is_null() { return DPERR_INVALIDPARAMS; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(q) = st.msg_queue.get_mut(&app_id) else { return DPERR_NOMESSAGES; };
                let Some((mflags, front)) = q.front() else { return DPERR_NOMESSAGES; };
                let cap = std::ptr::read_unaligned(psz) as usize;
                let needed = front.len();
                let mf = *mflags;
                std::ptr::write_unaligned(psz, needed as DWORD);
                if dst.is_null() || cap < needed { return DPERR_BUFFERTOOSMALL; }
                let (_, msg) = q.pop_front().unwrap();
                if !out_flags.is_null() { std::ptr::write_unaligned(out_flags, mf); }
                if !msg.is_empty() { std::ptr::copy_nonoverlapping(msg.as_ptr(), dst, msg.len()); }
                DP_OK
            }
            pub unsafe extern "win64" fn run_application(
                this: *mut c_void,
                _fl: DWORD,
                _app_id: *mut DWORD,
                _conn: *const DplConnection,
                _h_ev: HANDLE,
            ) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DPERR_UNSUPPORTED
            }
            pub unsafe extern "win64" fn send_lobby_message(
                this: *mut c_void,
                fl: DWORD,
                app_id: DWORD,
                data: *const u8,
                sz: DWORD,
            ) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if sz > 0 && data.is_null() { return DPERR_INVALIDPARAMS; }
                let n = (sz as usize).min(1024 * 1024);
                let mut buf = vec![0u8; n];
                if n > 0 { std::ptr::copy_nonoverlapping(data, buf.as_mut_ptr(), n); }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                st.msg_queue.entry(app_id).or_default().push_back((fl, buf));
                DP_OK
            }
            pub unsafe extern "win64" fn set_connection_settings(
                this: *mut c_void,
                _fl: DWORD,
                app_id: DWORD,
                conn_ptr: *const DplConnection,
            ) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if conn_ptr.is_null() { return DPERR_INVALIDPARAMS; }
                let c = std::ptr::read_unaligned(conn_ptr);
                let (sflags, ginst, gapp, maxp, sname, pwd) = if c.lp_session_desc.is_null() {
                    (0, Guid::ZERO, Guid::ZERO, 0, String::new(), String::new())
                } else {
                    let sd = std::ptr::read_unaligned(c.lp_session_desc);
                    (
                        sd.dw_flags,
                        sd.guid_instance,
                        sd.guid_application,
                        sd.dw_max_players,
                        read_dp_string(sd.session_name, $ansi),
                        read_dp_string(sd.password, $ansi),
                    )
                };
                let (pshort, plong) = if c.lp_player_name.is_null() {
                    (String::new(), String::new())
                } else {
                    let nm = std::ptr::read_unaligned(c.lp_player_name);
                    (read_dp_string(nm.short_name, $ansi), read_dp_string(nm.long_name, $ansi))
                };
                let mut addr = Vec::new();
                if c.dw_address_size > 0 && !c.lp_address.is_null() {
                    let n = (c.dw_address_size as usize).min(64 * 1024);
                    addr.resize(n, 0);
                    std::ptr::copy_nonoverlapping(c.lp_address as *const u8, addr.as_mut_ptr(), n);
                }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                st.conn_settings.insert(app_id, StoredConnSettings {
                    flags: c.dw_flags,
                    guid_sp: c.guid_sp,
                    session_flags: sflags,
                    guid_instance: ginst,
                    guid_application: gapp,
                    max_players: maxp,
                    session_name: sname,
                    password: pwd,
                    player_short: pshort,
                    player_long: plong,
                    address_blob: addr,
                });
                DP_OK
            }
            pub unsafe extern "win64" fn set_lobby_message_event(this: *mut c_void, _fl: DWORD, app_id: DWORD, h_ev: HANDLE) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                st.msg_events.insert(app_id, h_ev as usize);
                DP_OK
            }
            pub unsafe extern "win64" fn create_compound_address(
                this: *mut c_void,
                elems: *const DpCompoundAddressElement,
                count: DWORD,
                addr: *mut u8,
                psz: *mut DWORD,
            ) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                dpl_create_compound_address_impl(elems, count, addr, psz)
            }
            pub unsafe extern "win64" fn connect_ex(
                this: *mut c_void,
                _fl: DWORD,
                riid: *const Guid,
                out_dp: *mut *mut c_void,
                outer: *mut c_void,
            ) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if out_dp.is_null() { return E_POINTER; }
                write_null_out(out_dp);
                if !outer.is_null() { return DPERR_INVALIDPARAMS; }
                let saved = {
                    let st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(s) = st.conn_settings.get(&0).cloned() else {
                        return DPERR_NOTLOBBIED;
                    };
                    s
                };
                let dp = DirectPlayObj::new();
                {
                    let mut st = (*dp).state.lock().unwrap_or_else(|e| e.into_inner());
                    st.sp_guid = Some(saved.guid_sp);
                    st.connection_blob = saved.address_blob;
                    st.session = Some(DpSessionState {
                        flags: saved.session_flags,
                        guid_instance: saved.guid_instance,
                        guid_application: saved.guid_application,
                        max_players: saved.max_players,
                        session_name: saved.session_name,
                        password: saved.password,
                        user: [0; 4],
                        is_host: (saved.flags & DPOPEN_CREATE) != 0,
                        new_players_enabled: true,
                    });
                }
                let hr = DirectPlayObj::qi(dp, riid, out_dp);
                DirectPlayObj::release(dp);
                hr
            }
            pub unsafe extern "win64" fn register_application(this: *mut c_void, _fl: DWORD, desc_ptr: *const DpApplicationDesc) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                if desc_ptr.is_null() { return DPERR_INVALIDPARAMS; }
                let d = std::ptr::read_unaligned(desc_ptr);
                let app = RegisteredApp {
                    guid: d.guid_application,
                    name: read_dp_string(d.app_name, $ansi),
                    filename: read_dp_string(d.filename, $ansi),
                    command_line: read_dp_string(d.command_line, $ansi),
                    path: read_dp_string(d.path, $ansi),
                    current_dir: read_dp_string(d.current_directory, $ansi),
                };
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                st.apps.insert(app.guid, app);
                DP_OK
            }
            pub unsafe extern "win64" fn unregister_application(this: *mut c_void, _fl: DWORD, guid_app: *const Guid) -> HRESULT {
                let o = obj(this);
                if o.is_null() { return DPERR_INVALIDOBJECT; }
                let Some(g) = read_guid(guid_app) else { return DPERR_INVALIDPARAMS; };
                let mut st = (*o).state.lock().unwrap_or_else(|e| e.into_inner());
                if st.apps.remove(&g).is_some() { DP_OK } else { DPERR_NOTREGISTERED }
            }
            pub unsafe extern "win64" fn wait_for_connection_settings(this: *mut c_void, _fl: DWORD) -> HRESULT {
                if obj(this).is_null() { return DPERR_INVALIDOBJECT; }
                DP_OK
            }

            pub fn make_vtbl() -> [usize; 19] {
                [
                    qi as *const () as usize,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    connect as *const () as usize,
                    create_address as *const () as usize,
                    enum_address as *const () as usize,
                    enum_address_types as *const () as usize,
                    enum_local_applications as *const () as usize,
                    get_connection_settings as *const () as usize,
                    receive_lobby_message as *const () as usize,
                    run_application as *const () as usize,
                    send_lobby_message as *const () as usize,
                    set_connection_settings as *const () as usize,
                    set_lobby_message_event as *const () as usize,
                    create_compound_address as *const () as usize,
                    connect_ex as *const () as usize,
                    register_application as *const () as usize,
                    unregister_application as *const () as usize,
                    wait_for_connection_settings as *const () as usize,
                ]
            }
        }
    };
}

define_dpl3_methods!(dpl3_w, 0, false);
define_dpl3_methods!(dpl3_a, LOBBY_OFF_A, true);

fn dpl3_w_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, dpl3_w::make_vtbl)
}

fn dpl3_a_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, dpl3_a::make_vtbl)
}

// ============================================================================
// IClassFactory
// ============================================================================

#[derive(Clone, Copy)]
enum DPlayClass {
    DirectPlay,
    DirectPlayLobby,
}

struct DPlayCFInner {
    kind: DPlayClass,
}
type PDPlayCF = *mut ComObj<DPlayCFInner>;

unsafe extern "win64" fn dpcf_qi(this: PDPlayCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn dpcf_create_instance(
    this: PDPlayCF,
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
    match ComObj::inner(this).kind {
        DPlayClass::DirectPlay => {
            let obj = DirectPlayObj::new();
            let hr = DirectPlayObj::qi(obj, riid, ppv);
            DirectPlayObj::release(obj);
            hr
        }
        DPlayClass::DirectPlayLobby => {
            let obj = DirectPlayLobbyObj::new();
            let hr = DirectPlayLobbyObj::qi(obj, riid, ppv);
            DirectPlayLobbyObj::release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn dpcf_lock_server(_this: PDPlayCF, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn dpcf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dpcf_qi as *const () as usize,
            com_add_ref::<DPlayCFInner> as *const () as usize,
            com_release::<DPlayCFInner> as *const () as usize,
            dpcf_create_instance as *const () as usize,
            dpcf_lock_server as *const () as usize,
        ]
    })
}

// ============================================================================
// DLL Exports (dplayx.dll)
// ============================================================================

pub unsafe extern "win64" fn DirectPlayCreate(
    lp_guid: *const Guid,
    lplp_dp: *mut *mut c_void,
    punk_outer: *mut c_void,
) -> HRESULT {
    if lplp_dp.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    write_null_out(lplp_dp);
    if !punk_outer.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let obj = DirectPlayObj::new();
    let hr = dp_initialize_impl(obj, lp_guid);
    if hr < 0 {
        DirectPlayObj::release(obj);
        return hr;
    }
    let qhr = DirectPlayObj::qi(obj, &IID_IDIRECTPLAY, lplp_dp);
    DirectPlayObj::release(obj);
    qhr
}

pub unsafe extern "win64" fn DirectPlayEnumerateA(
    lp_enum_cb: usize,
    lp_context: *mut c_void,
) -> HRESULT {
    if lp_enum_cb == 0 {
        return DPERR_INVALIDPARAMS;
    }
    let mut sp = DPSPGUID_TCPIP;
    let mut name = b"Internet TCP/IP Connection For DirectPlay\0".to_vec();
    let _ = crate::call_guest8(
        lp_enum_cb,
        (&mut sp as *mut Guid) as u64,
        name.as_mut_ptr() as u64,
        0x0006_0000,
        0,
        lp_context as u64,
        0,
        0,
        0,
    );
    DP_OK
}

pub unsafe extern "win64" fn DirectPlayEnumerate(
    lp_enum_cb: usize,
    lp_context: *mut c_void,
) -> HRESULT {
    DirectPlayEnumerateA(lp_enum_cb, lp_context)
}

pub unsafe extern "win64" fn DirectPlayEnumerateW(
    lp_enum_cb: usize,
    lp_context: *mut c_void,
) -> HRESULT {
    if lp_enum_cb == 0 {
        return DPERR_INVALIDPARAMS;
    }
    let mut sp = DPSPGUID_TCPIP;
    let mut name: Vec<u16> = "Internet TCP/IP Connection For DirectPlay"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let _ = crate::call_guest8(
        lp_enum_cb,
        (&mut sp as *mut Guid) as u64,
        name.as_mut_ptr() as u64,
        0x0006_0000,
        0,
        lp_context as u64,
        0,
        0,
        0,
    );
    DP_OK
}

pub unsafe extern "win64" fn DirectPlayLobbyCreateA(
    lpguid_sp: *const Guid,
    lplp_dpl: *mut *mut c_void,
    punk_outer: *mut c_void,
    _lp_data: *mut c_void,
    dw_data_size: DWORD,
) -> HRESULT {
    if lplp_dpl.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    write_null_out(lplp_dpl);
    if !punk_outer.is_null() || !lpguid_sp.is_null() || dw_data_size != 0 {
        return DPERR_INVALIDPARAMS;
    }
    let obj = DirectPlayLobbyObj::new();
    let hr = DirectPlayLobbyObj::qi(obj, &IID_IDIRECTPLAY_LOBBYA, lplp_dpl);
    DirectPlayLobbyObj::release(obj);
    hr
}

pub unsafe extern "win64" fn DirectPlayLobbyCreateW(
    lpguid_sp: *const Guid,
    lplp_dpl: *mut *mut c_void,
    punk_outer: *mut c_void,
    _lp_data: *mut c_void,
    dw_data_size: DWORD,
) -> HRESULT {
    if lplp_dpl.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    write_null_out(lplp_dpl);
    if !punk_outer.is_null() || !lpguid_sp.is_null() || dw_data_size != 0 {
        return DPERR_INVALIDPARAMS;
    }
    let obj = DirectPlayLobbyObj::new();
    let hr = DirectPlayLobbyObj::qi(obj, &IID_IDIRECTPLAY_LOBBY, lplp_dpl);
    DirectPlayLobbyObj::release(obj);
    hr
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
    let kind = if clsid == CLSID_DIRECTPLAY {
        DPlayClass::DirectPlay
    } else if clsid == CLSID_DIRECTPLAY_LOBBY {
        DPlayClass::DirectPlayLobby
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(dpcf_vtbl(), DPlayCFInner { kind });
    let hr = dpcf_qi(cf, riid, ppv);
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

    unsafe extern "win64" fn enum_sp_a(
        g: *const Guid,
        name: *const u8,
        _maj: DWORD,
        _min: DWORD,
        ctx: *mut c_void,
    ) -> BOOL {
        let seen = &mut *(ctx as *mut Vec<(Guid, String)>);
        seen.push((std::ptr::read_unaligned(g), crate::strings::from_ansi(name)));
        1
    }

    unsafe extern "win64" fn enum_addr_cb(
        g: *const Guid,
        sz: DWORD,
        data: *const u8,
        ctx: *mut c_void,
    ) -> BOOL {
        let out = &mut *(ctx as *mut Vec<(Guid, Vec<u8>)>);
        let slice = std::slice::from_raw_parts(data, sz as usize);
        out.push((std::ptr::read_unaligned(g), slice.to_vec()));
        1
    }

    #[test]
    fn dplayx_enumerate_and_dp4_session_messaging() {
        unsafe {
            let mut providers: Vec<(Guid, String)> = Vec::new();
            assert_eq!(
                DirectPlayEnumerate(enum_sp_a as *const () as usize, (&mut providers as *mut Vec<_>) as *mut c_void),
                DP_OK
            );
            assert_eq!(providers.len(), 1);
            assert_eq!(providers[0].0, DPSPGUID_TCPIP);

            // Create IDirectPlay4A via DllGetClassObject and verify canonical IUnknown identity.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DIRECTPLAY, &IID_IClassFactory, &mut cf), S_OK);
            let mut dp4a: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, (&IID_IDIRECTPLAY4A as *const Guid) as u64, (&mut dp4a as *mut *mut c_void) as u64),
                S_OK
            );
            let mut dp4w: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dp4a, &IID_IDIRECTPLAY4, &mut dp4w), S_OK);
            let mut u1: *mut c_void = std::ptr::null_mut();
            let mut u2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dp4a, &IID_IUnknown, &mut u1), S_OK);
            assert_eq!(com_call_qi(dp4w, &IID_IUnknown, &mut u2), S_OK);
            assert_eq!(u1, u2);
            com_call_release(u1);
            com_call_release(u2);
            com_call_release(dp4w);

            // Initialize, open session, create player, send & receive message.
            let init_fn: unsafe extern "win64" fn(*mut c_void, *const Guid) -> HRESULT = vtbl_fn(dp4a, 23);
            let open_fn: unsafe extern "win64" fn(*mut c_void, *mut DpSessionDesc2, DWORD) -> HRESULT = vtbl_fn(dp4a, 24);
            let create_player: unsafe extern "win64" fn(*mut c_void, *mut DPID, *const DpName, HANDLE, *const u8, DWORD, DWORD) -> HRESULT = vtbl_fn(dp4a, 6);
            let send_fn: unsafe extern "win64" fn(*mut c_void, DPID, DPID, DWORD, *const u8, DWORD) -> HRESULT = vtbl_fn(dp4a, 26);
            let recv_fn: unsafe extern "win64" fn(*mut c_void, *mut DPID, *mut DPID, DWORD, *mut u8, *mut DWORD) -> HRESULT = vtbl_fn(dp4a, 25);
            let get_pname: unsafe extern "win64" fn(*mut c_void, DPID, *mut u8, *mut DWORD) -> HRESULT = vtbl_fn(dp4a, 21);

            assert_eq!(init_fn(dp4a, &DPSPGUID_TCPIP), DP_OK);
            let mut sname = b"Arena\0".to_vec();
            let mut sd = DpSessionDesc2 {
                dw_size: std::mem::size_of::<DpSessionDesc2>() as DWORD,
                dw_flags: 0,
                guid_instance: Guid::ZERO,
                guid_application: CLSID_DIRECTPLAY,
                dw_max_players: 8,
                dw_current_players: 0,
                session_name: sname.as_mut_ptr() as *mut c_void,
                password: std::ptr::null_mut(),
                dw_reserved1: 0,
                dw_reserved2: 0,
                dw_user1: 42,
                dw_user2: 0,
                dw_user3: 0,
                dw_user4: 0,
            };
            assert_eq!(open_fn(dp4a, &mut sd, DPOPEN_CREATE), DP_OK);
            assert_ne!(sd.guid_instance, Guid::ZERO);

            let mut p1_short = b"Hero\0".to_vec();
            let mut p1_long = b"Hero Player\0".to_vec();
            let nm = DpName {
                dw_size: std::mem::size_of::<DpName>() as DWORD,
                dw_flags: 0,
                short_name: p1_short.as_mut_ptr() as *mut c_void,
                long_name: p1_long.as_mut_ptr() as *mut c_void,
            };
            let mut pid = 0u32;
            assert_eq!(create_player(dp4a, &mut pid, &nm, std::ptr::null_mut(), std::ptr::null(), 0, 0), DP_OK);
            assert!(pid >= 2);

            let mut nsz = 0u32;
            assert_eq!(get_pname(dp4a, pid, std::ptr::null_mut(), &mut nsz), DPERR_BUFFERTOOSMALL);
            let mut nbuf = vec![0u8; nsz as usize];
            assert_eq!(get_pname(dp4a, pid, nbuf.as_mut_ptr(), &mut nsz), DP_OK);
            let unpacked = std::ptr::read_unaligned(nbuf.as_ptr() as *const DpName);
            assert_eq!(crate::strings::from_ansi(unpacked.short_name as *const u8), "Hero");

            let msg = b"ping";
            assert_eq!(send_fn(dp4a, pid, pid, 0, msg.as_ptr(), msg.len() as DWORD), DP_OK);
            let mut out = [0u8; 16];
            let mut out_sz = out.len() as DWORD;
            let mut from_id = 0u32;
            let mut to_id = 0u32;
            assert_eq!(recv_fn(dp4a, &mut from_id, &mut to_id, 0, out.as_mut_ptr(), &mut out_sz), DP_OK);
            assert_eq!(from_id, pid);
            assert_eq!(&out[..out_sz as usize], b"ping");

            com_call_release(dp4a);
            com_call_release(cf);
        }
    }

    #[test]
    fn dplayx_lobby_address_roundtrip_and_connect() {
        unsafe {
            let mut dpl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DirectPlayLobbyCreateA(std::ptr::null(), &mut dpl, std::ptr::null_mut(), std::ptr::null_mut(), 0),
                DP_OK
            );
            let mut dpl3: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dpl, &IID_IDIRECTPLAY_LOBBY3A, &mut dpl3), S_OK);
            com_call_release(dpl);

            let create_addr: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *const Guid,
                *const u8,
                DWORD,
                *mut u8,
                *mut DWORD,
            ) -> HRESULT = vtbl_fn(dpl3, 4);
            let enum_addr: unsafe extern "win64" fn(*mut c_void, usize, *const u8, DWORD, *mut c_void) -> HRESULT =
                vtbl_fn(dpl3, 5);

            let host = b"127.0.0.1\0";
            let mut sz = 0u32;
            assert_eq!(
                create_addr(dpl3, &DPSPGUID_TCPIP, &DPAID_INET, host.as_ptr(), host.len() as DWORD, std::ptr::null_mut(), &mut sz),
                DPERR_BUFFERTOOSMALL
            );
            let mut blob = vec![0u8; sz as usize];
            assert_eq!(
                create_addr(dpl3, &DPSPGUID_TCPIP, &DPAID_INET, host.as_ptr(), host.len() as DWORD, blob.as_mut_ptr(), &mut sz),
                DP_OK
            );

            let mut parsed: Vec<(Guid, Vec<u8>)> = Vec::new();
            assert_eq!(
                enum_addr(dpl3, enum_addr_cb as *const () as usize, blob.as_ptr(), sz, (&mut parsed as *mut Vec<_>) as *mut c_void),
                DP_OK
            );
            assert_eq!(parsed.len(), 3);
            assert_eq!(parsed[0].0, DPAID_TOTALSIZE);
            assert_eq!(parsed[1].0, DPAID_SERVICEPROVIDER);
            assert_eq!(parsed[2].0, DPAID_INET);
            assert_eq!(parsed[2].1, host);

            com_call_release(dpl3);
        }
    }
}
