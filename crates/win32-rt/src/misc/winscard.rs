// Ported from Wine 11.23 dlls/winscard/ and include/winscard.h (LGPL-2.1-or-later)
//! `winscard.dll`: PC/SC Smart Card Resource Manager API.
//!
//! Implements context lifecycle (`SCardEstablishContext`, `SCardReleaseContext`,
//! `SCardIsValidContext`), `SCARD_AUTOALLOCATE` + `SCardFreeMemory`, reader &
//! group database (`SCardListReadersA/W`, `SCardListReaderGroupsA/W`,
//! `SCardIntroduceReader*`, `SCardAddReaderToGroup*`, `SCardForgetReader*`),
//! status monitoring (`SCardGetStatusChangeA/W`, `SCardCancel`), direct card
//! connections (`SCardConnectA/W`, `SCardReconnect`, `SCardDisconnect`,
//! `SCardStatusA/W`, `SCardState`, `SCardBeginTransaction`,
//! `SCardEndTransaction`, `SCardTransmit`, `SCardControl`, `SCardGetAttrib`,
//! `SCardSetAttrib`), started event (`SCardAccessStartedEvent`), and the
//! `g_rgSCardT0Pci` / `g_rgSCardT1Pci` / `g_rgSCardRawPci` data exports.

use crate::heap::process_heap;
use crate::kernel32::memory::{HeapAlloc, HeapFree};
use crate::kernel32::threads::CreateEventW;
use crate::strings;
use crate::types::{
    BYTE, DWORD, GUID, HANDLE, LONG, LPCSTR, LPCVOID, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE,
    ULONG_PTR,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub type SCARDCONTEXT = ULONG_PTR;
pub type SCARDHANDLE = ULONG_PTR;

// ---------------------------------------------------------------------------
// Constants & error codes (winscard.h, winsmcrd.h, scarderr.h)
// ---------------------------------------------------------------------------

const ERROR_INVALID_HANDLE: LONG = 6;

const SCARD_S_SUCCESS: LONG = 0;
const SCARD_F_INTERNAL_ERROR: LONG = 0x8010_0001u32 as i32;
const SCARD_E_CANCELLED: LONG = 0x8010_0002u32 as i32;
const SCARD_E_INVALID_HANDLE: LONG = 0x8010_0003u32 as i32;
const SCARD_E_INVALID_PARAMETER: LONG = 0x8010_0004u32 as i32;
const SCARD_E_NO_MEMORY: LONG = 0x8010_0006u32 as i32;
const SCARD_E_INSUFFICIENT_BUFFER: LONG = 0x8010_0008u32 as i32;
const SCARD_E_UNKNOWN_READER: LONG = 0x8010_0009u32 as i32;
const SCARD_E_TIMEOUT: LONG = 0x8010_000Au32 as i32;
const SCARD_E_NO_SMARTCARD: LONG = 0x8010_000Cu32 as i32;
const SCARD_E_UNKNOWN_CARD: LONG = 0x8010_000Du32 as i32;
const SCARD_E_PROTO_MISMATCH: LONG = 0x8010_000Fu32 as i32;
const SCARD_E_INVALID_VALUE: LONG = 0x8010_0011u32 as i32;
const SCARD_E_NOT_TRANSACTED: LONG = 0x8010_0016u32 as i32;
const SCARD_E_UNSUPPORTED_FEATURE: LONG = 0x8010_0022u32 as i32;
const SCARD_E_NO_READERS_AVAILABLE: LONG = 0x8010_002Eu32 as i32;

const SCARD_SCOPE_USER: DWORD = 0;
const SCARD_SCOPE_TERMINAL: DWORD = 1;
const SCARD_SCOPE_SYSTEM: DWORD = 2;

const SCARD_AUTOALLOCATE: DWORD = 0xFFFF_FFFF;

const SCARD_PROTOCOL_UNDEFINED: DWORD = 0x0000_0000;
const SCARD_PROTOCOL_T0: DWORD = 0x0000_0001;
const SCARD_PROTOCOL_T1: DWORD = 0x0000_0002;
const SCARD_PROTOCOL_RAW: DWORD = 0x0001_0000;

const SCARD_ABSENT: DWORD = 1;

const SCARD_SHARE_EXCLUSIVE: DWORD = 1;
const SCARD_SHARE_SHARED: DWORD = 2;
const SCARD_SHARE_DIRECT: DWORD = 3;

const SCARD_STATE_IGNORE: DWORD = 0x0000_0001;
const SCARD_STATE_CHANGED: DWORD = 0x0000_0002;
const SCARD_STATE_UNKNOWN: DWORD = 0x0000_0004;
const SCARD_STATE_EMPTY: DWORD = 0x0000_0010;

const SCARD_ATTR_VENDOR_NAME: DWORD = (1 << 16) | 0x0100;
const SCARD_ATTR_DEVICE_FRIENDLY_NAME_A: DWORD = (0x7FFF << 16) | 0x0003;

const DEFAULT_READER_GROUP: &str = "SCard$DefaultReaders";
const PNP_NOTIFICATION_READER: &str = r"\\?PnP?\Notification";

// ---------------------------------------------------------------------------
// ABI structures & exported PCI data globals
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SCARD_IO_REQUEST {
    pub dwProtocol: DWORD,
    pub cbPciLength: DWORD,
}
const _: () = assert!(std::mem::size_of::<SCARD_IO_REQUEST>() == 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SCARD_READERSTATEA {
    pub szReader: LPCSTR,
    pub pvUserData: LPVOID,
    pub dwCurrentState: DWORD,
    pub dwEventState: DWORD,
    pub cbAtr: DWORD,
    pub rgbAtr: [BYTE; 36],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SCARD_READERSTATEW {
    pub szReader: LPCWSTR,
    pub pvUserData: LPVOID,
    pub dwCurrentState: DWORD,
    pub dwEventState: DWORD,
    pub cbAtr: DWORD,
    pub rgbAtr: [BYTE; 36],
}

pub static g_rgSCardT0Pci: SCARD_IO_REQUEST =
    SCARD_IO_REQUEST { dwProtocol: SCARD_PROTOCOL_T0, cbPciLength: 8 };
pub static g_rgSCardT1Pci: SCARD_IO_REQUEST =
    SCARD_IO_REQUEST { dwProtocol: SCARD_PROTOCOL_T1, cbPciLength: 8 };
pub static g_rgSCardRawPci: SCARD_IO_REQUEST =
    SCARD_IO_REQUEST { dwProtocol: SCARD_PROTOCOL_RAW, cbPciLength: 8 };

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "g_rgSCardT0Pci",
        ptr: crate::Ptr(&g_rgSCardT0Pci as *const SCARD_IO_REQUEST as *const ()),
    },
    crate::Export {
        name: "g_rgSCardT1Pci",
        ptr: crate::Ptr(&g_rgSCardT1Pci as *const SCARD_IO_REQUEST as *const ()),
    },
    crate::Export {
        name: "g_rgSCardRawPci",
        ptr: crate::Ptr(&g_rgSCardRawPci as *const SCARD_IO_REQUEST as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// PC/SC Resource Manager State
// ---------------------------------------------------------------------------

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x5CA0_0001);

fn alloc_handle() -> usize {
    NEXT_HANDLE.fetch_add(1, Ordering::AcqRel)
}

struct ContextEntry {
    scope: DWORD,
    cancelled: bool,
    auto_allocs: HashSet<usize>,
}

struct CardConnection {
    context: SCARDCONTEXT,
    reader: String,
    share_mode: DWORD,
    protocol: DWORD,
    in_transaction: bool,
    attrs: HashMap<DWORD, Vec<u8>>,
}

struct ScardState {
    contexts: HashMap<SCARDCONTEXT, ContextEntry>,
    connections: HashMap<SCARDHANDLE, CardConnection>,
    /// Reader name -> set of groups it belongs to.
    readers: BTreeMap<String, BTreeSet<String>>,
    /// Known reader groups (always includes `SCard$DefaultReaders`).
    groups: BTreeSet<String>,
    /// Known card types (name -> ATR).
    cards: BTreeMap<String, Vec<u8>>,
    started_event: usize,
}

impl Default for ScardState {
    fn default() -> Self {
        let mut groups = BTreeSet::new();
        groups.insert(DEFAULT_READER_GROUP.to_string());
        Self {
            contexts: HashMap::new(),
            connections: HashMap::new(),
            readers: BTreeMap::new(),
            groups,
            cards: BTreeMap::new(),
            started_event: 0,
        }
    }
}

fn scard_state() -> &'static Mutex<ScardState> {
    static STATE: OnceLock<Mutex<ScardState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ScardState::default()))
}

// ---------------------------------------------------------------------------
// Multi-SZ & SCARD_AUTOALLOCATE helpers
// ---------------------------------------------------------------------------

unsafe fn parse_multisz_a(p: LPCSTR) -> Vec<String> {
    if p.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = p;
    loop {
        if ptr::read_unaligned(cur) == 0 {
            break;
        }
        let s = strings::from_ansi(cur);
        let step = strings::strlen(cur) + 1;
        out.push(s);
        cur = cur.add(step);
    }
    out
}

unsafe fn parse_multisz_w(p: LPCWSTR) -> Vec<String> {
    if p.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = p;
    loop {
        if ptr::read_unaligned(cur) == 0 {
            break;
        }
        let s = strings::from_wide(cur);
        let units = strings::wcslen(cur) + 1;
        out.push(s);
        cur = cur.add(units);
    }
    out
}

unsafe fn write_multisz_a(
    ctx: SCARDCONTEXT,
    items: &[String],
    dst: LPSTR,
    dst_len: *mut DWORD,
) -> LONG {
    let mut buf: Vec<u8> = Vec::new();
    for item in items {
        buf.extend_from_slice(item.as_bytes());
        buf.push(0);
    }
    buf.push(0);
    let needed = buf.len() as DWORD;
    let cur_len = ptr::read_unaligned(dst_len);
    if cur_len == SCARD_AUTOALLOCATE {
        if dst.is_null() {
            return SCARD_E_INVALID_PARAMETER;
        }
        let mem = HeapAlloc(process_heap(), 0, buf.len());
        if mem.is_null() {
            return SCARD_E_NO_MEMORY;
        }
        ptr::copy_nonoverlapping(buf.as_ptr(), mem as *mut u8, buf.len());
        {
            let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = st.contexts.get_mut(&ctx) {
                c.auto_allocs.insert(mem as usize);
            }
        }
        ptr::write_unaligned(dst as *mut LPSTR, mem as LPSTR);
        ptr::write_unaligned(dst_len, needed);
        return SCARD_S_SUCCESS;
    }
    if dst.is_null() {
        ptr::write_unaligned(dst_len, needed);
        return SCARD_S_SUCCESS;
    }
    if cur_len < needed {
        ptr::write_unaligned(dst_len, needed);
        return SCARD_E_INSUFFICIENT_BUFFER;
    }
    ptr::copy_nonoverlapping(buf.as_ptr(), dst, buf.len());
    ptr::write_unaligned(dst_len, needed);
    SCARD_S_SUCCESS
}

unsafe fn write_multisz_w(
    ctx: SCARDCONTEXT,
    items: &[String],
    dst: LPWSTR,
    dst_len: *mut DWORD,
) -> LONG {
    let mut units: Vec<u16> = Vec::new();
    for item in items {
        units.extend(item.encode_utf16());
        units.push(0);
    }
    units.push(0);
    let needed_chars = units.len() as DWORD;
    let byte_len = units.len() * 2;
    let cur_len = ptr::read_unaligned(dst_len);
    if cur_len == SCARD_AUTOALLOCATE {
        if dst.is_null() {
            return SCARD_E_INVALID_PARAMETER;
        }
        let mem = HeapAlloc(process_heap(), 0, byte_len);
        if mem.is_null() {
            return SCARD_E_NO_MEMORY;
        }
        ptr::copy_nonoverlapping(units.as_ptr() as *const u8, mem as *mut u8, byte_len);
        {
            let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = st.contexts.get_mut(&ctx) {
                c.auto_allocs.insert(mem as usize);
            }
        }
        ptr::write_unaligned(dst as *mut LPWSTR, mem as LPWSTR);
        ptr::write_unaligned(dst_len, needed_chars);
        return SCARD_S_SUCCESS;
    }
    if dst.is_null() {
        ptr::write_unaligned(dst_len, needed_chars);
        return SCARD_S_SUCCESS;
    }
    if cur_len < needed_chars {
        ptr::write_unaligned(dst_len, needed_chars);
        return SCARD_E_INSUFFICIENT_BUFFER;
    }
    ptr::copy_nonoverlapping(units.as_ptr() as *const u8, dst as *mut u8, byte_len);
    ptr::write_unaligned(dst_len, needed_chars);
    SCARD_S_SUCCESS
}

// ---------------------------------------------------------------------------
// 1. Context lifecycle & memory management
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SCardAccessStartedEvent() -> HANDLE {
    let existing = scard_state().lock().unwrap_or_else(|e| e.into_inner()).started_event;
    if existing != 0 {
        return existing as HANDLE;
    }
    let evt = CreateEventW(ptr::null_mut(), TRUE, TRUE, ptr::null());
    if evt.is_null() {
        return ptr::null_mut();
    }
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.started_event == 0 {
        st.started_event = evt as usize;
        evt
    } else {
        st.started_event as HANDLE
    }
}

pub unsafe extern "win64" fn SCardReleaseStartedEvent() {}

pub unsafe extern "win64" fn SCardEstablishContext(
    dw_scope: DWORD,
    _reserved1: LPCVOID,
    _reserved2: LPCVOID,
    ph_context: *mut SCARDCONTEXT,
) -> LONG {
    if ph_context.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    if dw_scope != SCARD_SCOPE_USER
        && dw_scope != SCARD_SCOPE_TERMINAL
        && dw_scope != SCARD_SCOPE_SYSTEM
    {
        return SCARD_E_INVALID_VALUE;
    }
    let h = alloc_handle();
    {
        let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        st.contexts.insert(
            h,
            ContextEntry { scope: dw_scope, cancelled: false, auto_allocs: HashSet::new() },
        );
    }
    ptr::write_unaligned(ph_context, h);
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardIsValidContext(h_context: SCARDCONTEXT) -> LONG {
    let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.contexts.contains_key(&h_context) {
        SCARD_S_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn SCardReleaseContext(h_context: SCARDCONTEXT) -> LONG {
    let entry = {
        let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = st.contexts.remove(&h_context) else {
            return ERROR_INVALID_HANDLE;
        };
        st.connections.retain(|_, conn| conn.context != h_context);
        c
    };
    let _ = entry.scope;
    let heap = process_heap();
    for p in entry.auto_allocs {
        HeapFree(heap, 0, p as LPVOID);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardCancel(h_context: SCARDCONTEXT) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.contexts.get_mut(&h_context) else {
        return ERROR_INVALID_HANDLE;
    };
    c.cancelled = true;
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardFreeMemory(h_context: SCARDCONTEXT, pv_mem: LPCVOID) -> LONG {
    if pv_mem.is_null() {
        return SCARD_S_SUCCESS;
    }
    let removed = {
        let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = st.contexts.get_mut(&h_context) else {
            return ERROR_INVALID_HANDLE;
        };
        c.auto_allocs.remove(&(pv_mem as usize))
    };
    if removed {
        HeapFree(process_heap(), 0, pv_mem as LPVOID);
    }
    SCARD_S_SUCCESS
}

// ---------------------------------------------------------------------------
// 2. Reader & Group enumeration and database management
// ---------------------------------------------------------------------------

fn collect_readers_for_groups(st: &ScardState, groups: &[String]) -> Vec<String> {
    if groups.is_empty() || groups.iter().any(|g| g == "SCard$AllReaders") {
        return st.readers.keys().cloned().collect();
    }
    st.readers
        .iter()
        .filter(|(_, r_groups)| groups.iter().any(|g| r_groups.contains(g)))
        .map(|(name, _)| name.clone())
        .collect()
}

pub unsafe extern "win64" fn SCardListReadersA(
    h_context: SCARDCONTEXT,
    msz_groups: LPCSTR,
    msz_readers: LPSTR,
    pcch_readers: *mut DWORD,
) -> LONG {
    if pcch_readers.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let req_groups = parse_multisz_a(msz_groups);
    let readers = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        if h_context != 0 && !st.contexts.contains_key(&h_context) {
            return ERROR_INVALID_HANDLE;
        }
        collect_readers_for_groups(&st, &req_groups)
    };
    if readers.is_empty() {
        return SCARD_E_NO_READERS_AVAILABLE;
    }
    write_multisz_a(h_context, &readers, msz_readers, pcch_readers)
}

pub unsafe extern "win64" fn SCardListReadersW(
    h_context: SCARDCONTEXT,
    msz_groups: LPCWSTR,
    msz_readers: LPWSTR,
    pcch_readers: *mut DWORD,
) -> LONG {
    if pcch_readers.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let req_groups = parse_multisz_w(msz_groups);
    let readers = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        if h_context != 0 && !st.contexts.contains_key(&h_context) {
            return ERROR_INVALID_HANDLE;
        }
        collect_readers_for_groups(&st, &req_groups)
    };
    if readers.is_empty() {
        return SCARD_E_NO_READERS_AVAILABLE;
    }
    write_multisz_w(h_context, &readers, msz_readers, pcch_readers)
}

pub unsafe extern "win64" fn SCardListReaderGroupsA(
    h_context: SCARDCONTEXT,
    msz_groups: LPSTR,
    pcch_groups: *mut DWORD,
) -> LONG {
    if pcch_groups.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let groups: Vec<String> = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        if h_context != 0 && !st.contexts.contains_key(&h_context) {
            return ERROR_INVALID_HANDLE;
        }
        st.groups.iter().cloned().collect()
    };
    write_multisz_a(h_context, &groups, msz_groups, pcch_groups)
}

pub unsafe extern "win64" fn SCardListReaderGroupsW(
    h_context: SCARDCONTEXT,
    msz_groups: LPWSTR,
    pcch_groups: *mut DWORD,
) -> LONG {
    if pcch_groups.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let groups: Vec<String> = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        if h_context != 0 && !st.contexts.contains_key(&h_context) {
            return ERROR_INVALID_HANDLE;
        }
        st.groups.iter().cloned().collect()
    };
    write_multisz_w(h_context, &groups, msz_groups, pcch_groups)
}

fn introduce_reader_impl(h_context: SCARDCONTEXT, reader: String) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    let entry = st.readers.entry(reader).or_default();
    entry.insert(DEFAULT_READER_GROUP.to_string());
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardIntroduceReaderA(
    h_context: SCARDCONTEXT,
    sz_reader_name: LPCSTR,
    _sz_device_name: LPCSTR,
) -> LONG {
    if sz_reader_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    introduce_reader_impl(h_context, strings::from_ansi(sz_reader_name))
}

pub unsafe extern "win64" fn SCardIntroduceReaderW(
    h_context: SCARDCONTEXT,
    sz_reader_name: LPCWSTR,
    _sz_device_name: LPCWSTR,
) -> LONG {
    if sz_reader_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    introduce_reader_impl(h_context, strings::from_wide(sz_reader_name))
}

pub unsafe extern "win64" fn SCardForgetReaderA(
    h_context: SCARDCONTEXT,
    sz_reader_name: LPCSTR,
) -> LONG {
    if sz_reader_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let name = strings::from_ansi(sz_reader_name);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    if st.readers.remove(&name).is_some() {
        SCARD_S_SUCCESS
    } else {
        SCARD_E_UNKNOWN_READER
    }
}

pub unsafe extern "win64" fn SCardForgetReaderW(
    h_context: SCARDCONTEXT,
    sz_reader_name: LPCWSTR,
) -> LONG {
    if sz_reader_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let name = strings::from_wide(sz_reader_name);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    if st.readers.remove(&name).is_some() {
        SCARD_S_SUCCESS
    } else {
        SCARD_E_UNKNOWN_READER
    }
}

pub unsafe extern "win64" fn SCardIntroduceReaderGroupA(
    h_context: SCARDCONTEXT,
    sz_group_name: LPCSTR,
) -> LONG {
    if sz_group_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    st.groups.insert(strings::from_ansi(sz_group_name));
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardIntroduceReaderGroupW(
    h_context: SCARDCONTEXT,
    sz_group_name: LPCWSTR,
) -> LONG {
    if sz_group_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    st.groups.insert(strings::from_wide(sz_group_name));
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardForgetReaderGroupA(
    h_context: SCARDCONTEXT,
    sz_group_name: LPCSTR,
) -> LONG {
    if sz_group_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let grp = strings::from_ansi(sz_group_name);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    st.groups.remove(&grp);
    for gset in st.readers.values_mut() {
        gset.remove(&grp);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardForgetReaderGroupW(
    h_context: SCARDCONTEXT,
    sz_group_name: LPCWSTR,
) -> LONG {
    if sz_group_name.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let grp = strings::from_wide(sz_group_name);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    st.groups.remove(&grp);
    for gset in st.readers.values_mut() {
        gset.remove(&grp);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardAddReaderToGroupA(
    h_context: SCARDCONTEXT,
    sz_reader: LPCSTR,
    sz_group: LPCSTR,
) -> LONG {
    if sz_reader.is_null() || sz_group.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let reader = strings::from_ansi(sz_reader);
    let group = strings::from_ansi(sz_group);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    st.groups.insert(group.clone());
    st.readers.entry(reader).or_default().insert(group);
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardAddReaderToGroupW(
    h_context: SCARDCONTEXT,
    sz_reader: LPCWSTR,
    sz_group: LPCWSTR,
) -> LONG {
    if sz_reader.is_null() || sz_group.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let reader = strings::from_wide(sz_reader);
    let group = strings::from_wide(sz_group);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    st.groups.insert(group.clone());
    st.readers.entry(reader).or_default().insert(group);
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardRemoveReaderFromGroupA(
    h_context: SCARDCONTEXT,
    sz_reader: LPCSTR,
    sz_group: LPCSTR,
) -> LONG {
    if sz_reader.is_null() || sz_group.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let reader = strings::from_ansi(sz_reader);
    let group = strings::from_ansi(sz_group);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    if let Some(gset) = st.readers.get_mut(&reader) {
        gset.remove(&group);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardRemoveReaderFromGroupW(
    h_context: SCARDCONTEXT,
    sz_reader: LPCWSTR,
    sz_group: LPCWSTR,
) -> LONG {
    if sz_reader.is_null() || sz_group.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let reader = strings::from_wide(sz_reader);
    let group = strings::from_wide(sz_group);
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    if let Some(gset) = st.readers.get_mut(&reader) {
        gset.remove(&group);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardListCardsA(
    h_context: SCARDCONTEXT,
    _pb_atr: *const BYTE,
    _rgguid_interfaces: *const GUID,
    _cguid_interface_count: DWORD,
    msz_cards: LPSTR,
    pcch_cards: *mut DWORD,
) -> LONG {
    if pcch_cards.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let cards: Vec<String> = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        if h_context != 0 && !st.contexts.contains_key(&h_context) {
            return ERROR_INVALID_HANDLE;
        }
        st.cards.keys().cloned().collect()
    };
    write_multisz_a(h_context, &cards, msz_cards, pcch_cards)
}

pub unsafe extern "win64" fn SCardListCardsW(
    h_context: SCARDCONTEXT,
    _pb_atr: *const BYTE,
    _rgguid_interfaces: *const GUID,
    _cguid_interface_count: DWORD,
    msz_cards: LPWSTR,
    pcch_cards: *mut DWORD,
) -> LONG {
    if pcch_cards.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let cards: Vec<String> = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        if h_context != 0 && !st.contexts.contains_key(&h_context) {
            return ERROR_INVALID_HANDLE;
        }
        st.cards.keys().cloned().collect()
    };
    write_multisz_w(h_context, &cards, msz_cards, pcch_cards)
}

// ---------------------------------------------------------------------------
// 3. Status monitoring (`SCardGetStatusChangeA/W`)
// ---------------------------------------------------------------------------

fn evaluate_reader_state(
    st: &ScardState,
    reader_name: Option<String>,
    cur_state: DWORD,
) -> (DWORD, bool) {
    if (cur_state & SCARD_STATE_IGNORE) != 0 {
        return (SCARD_STATE_IGNORE, false);
    }
    let Some(name) = reader_name else {
        return (SCARD_STATE_UNKNOWN | SCARD_STATE_CHANGED, true);
    };
    if name.eq_ignore_ascii_case(PNP_NOTIFICATION_READER) {
        let count = st.readers.len() as DWORD;
        let expected = cur_state >> 16;
        let ev = (count << 16) | if count != expected { SCARD_STATE_CHANGED } else { 0 };
        return (ev, count != expected);
    }
    let new_state = if st.readers.contains_key(&name) {
        SCARD_STATE_EMPTY
    } else {
        SCARD_STATE_UNKNOWN
    };
    let changed = (cur_state & !SCARD_STATE_CHANGED) != new_state;
    let ev = new_state | if changed { SCARD_STATE_CHANGED } else { 0 };
    (ev, changed)
}

pub unsafe extern "win64" fn SCardGetStatusChangeA(
    h_context: SCARDCONTEXT,
    _dw_timeout: DWORD,
    rg_reader_states: *mut SCARD_READERSTATEA,
    c_readers: DWORD,
) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.get_mut(&h_context) else {
        return ERROR_INVALID_HANDLE;
    };
    if ctx.cancelled {
        ctx.cancelled = false;
        return SCARD_E_CANCELLED;
    }
    if c_readers == 0 {
        return SCARD_S_SUCCESS;
    }
    if rg_reader_states.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let mut any_changed = false;
    for i in 0..(c_readers as usize) {
        let p = rg_reader_states.add(i);
        let mut rs = ptr::read_unaligned(p);
        let name = if rs.szReader.is_null() {
            None
        } else {
            Some(strings::from_ansi(rs.szReader))
        };
        let (ev, chg) = evaluate_reader_state(&st, name, rs.dwCurrentState);
        rs.dwEventState = ev;
        rs.cbAtr = 0;
        ptr::write_unaligned(p, rs);
        if chg {
            any_changed = true;
        }
    }
    if any_changed { SCARD_S_SUCCESS } else { SCARD_E_TIMEOUT }
}

pub unsafe extern "win64" fn SCardGetStatusChangeW(
    h_context: SCARDCONTEXT,
    _dw_timeout: DWORD,
    rg_reader_states: *mut SCARD_READERSTATEW,
    c_readers: DWORD,
) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = st.contexts.get_mut(&h_context) else {
        return ERROR_INVALID_HANDLE;
    };
    if ctx.cancelled {
        ctx.cancelled = false;
        return SCARD_E_CANCELLED;
    }
    if c_readers == 0 {
        return SCARD_S_SUCCESS;
    }
    if rg_reader_states.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let mut any_changed = false;
    for i in 0..(c_readers as usize) {
        let p = rg_reader_states.add(i);
        let mut rs = ptr::read_unaligned(p);
        let name = if rs.szReader.is_null() {
            None
        } else {
            Some(strings::from_wide(rs.szReader))
        };
        let (ev, chg) = evaluate_reader_state(&st, name, rs.dwCurrentState);
        rs.dwEventState = ev;
        rs.cbAtr = 0;
        ptr::write_unaligned(p, rs);
        if chg {
            any_changed = true;
        }
    }
    if any_changed { SCARD_S_SUCCESS } else { SCARD_E_TIMEOUT }
}

// ---------------------------------------------------------------------------
// 4. Card connection, transactions, transmit, control, status & attributes
// ---------------------------------------------------------------------------

unsafe fn connect_common(
    h_context: SCARDCONTEXT,
    reader: String,
    dw_share_mode: DWORD,
    dw_preferred_protocols: DWORD,
    ph_card: *mut SCARDHANDLE,
    pdw_active_protocol: *mut DWORD,
) -> LONG {
    if ph_card.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    if dw_share_mode != SCARD_SHARE_EXCLUSIVE
        && dw_share_mode != SCARD_SHARE_SHARED
        && dw_share_mode != SCARD_SHARE_DIRECT
    {
        return SCARD_E_INVALID_VALUE;
    }
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.contexts.contains_key(&h_context) {
        return ERROR_INVALID_HANDLE;
    }
    if !st.readers.contains_key(&reader) {
        return SCARD_E_UNKNOWN_READER;
    }
    if dw_share_mode != SCARD_SHARE_DIRECT {
        return SCARD_E_NO_SMARTCARD;
    }
    let active_proto = if dw_preferred_protocols == 0 {
        SCARD_PROTOCOL_UNDEFINED
    } else if (dw_preferred_protocols & SCARD_PROTOCOL_T1) != 0 {
        SCARD_PROTOCOL_T1
    } else if (dw_preferred_protocols & SCARD_PROTOCOL_T0) != 0 {
        SCARD_PROTOCOL_T0
    } else {
        SCARD_PROTOCOL_RAW
    };
    let h = alloc_handle();
    let mut attrs = HashMap::new();
    attrs.insert(SCARD_ATTR_VENDOR_NAME, b"Virtual PC/SC\0".to_vec());
    let mut friendly = reader.as_bytes().to_vec();
    friendly.push(0);
    attrs.insert(SCARD_ATTR_DEVICE_FRIENDLY_NAME_A, friendly);
    st.connections.insert(
        h,
        CardConnection {
            context: h_context,
            reader,
            share_mode: dw_share_mode,
            protocol: active_proto,
            in_transaction: false,
            attrs,
        },
    );
    ptr::write_unaligned(ph_card, h);
    if !pdw_active_protocol.is_null() {
        ptr::write_unaligned(pdw_active_protocol, active_proto);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardConnectA(
    h_context: SCARDCONTEXT,
    sz_reader: LPCSTR,
    dw_share_mode: DWORD,
    dw_preferred_protocols: DWORD,
    ph_card: *mut SCARDHANDLE,
    pdw_active_protocol: *mut DWORD,
) -> LONG {
    if sz_reader.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    connect_common(
        h_context,
        strings::from_ansi(sz_reader),
        dw_share_mode,
        dw_preferred_protocols,
        ph_card,
        pdw_active_protocol,
    )
}

pub unsafe extern "win64" fn SCardConnectW(
    h_context: SCARDCONTEXT,
    sz_reader: LPCWSTR,
    dw_share_mode: DWORD,
    dw_preferred_protocols: DWORD,
    ph_card: *mut SCARDHANDLE,
    pdw_active_protocol: *mut DWORD,
) -> LONG {
    if sz_reader.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    connect_common(
        h_context,
        strings::from_wide(sz_reader),
        dw_share_mode,
        dw_preferred_protocols,
        ph_card,
        pdw_active_protocol,
    )
}

pub unsafe extern "win64" fn SCardReconnect(
    h_card: SCARDHANDLE,
    dw_share_mode: DWORD,
    dw_preferred_protocols: DWORD,
    _dw_initialization: DWORD,
    pdw_active_protocol: *mut DWORD,
) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = st.connections.get_mut(&h_card) else {
        return ERROR_INVALID_HANDLE;
    };
    conn.share_mode = dw_share_mode;
    if dw_preferred_protocols != 0 {
        conn.protocol = dw_preferred_protocols;
    }
    if !pdw_active_protocol.is_null() {
        ptr::write_unaligned(pdw_active_protocol, conn.protocol);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardDisconnect(
    h_card: SCARDHANDLE,
    _dw_disposition: DWORD,
) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.connections.remove(&h_card).is_some() {
        SCARD_S_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn SCardBeginTransaction(h_card: SCARDHANDLE) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = st.connections.get_mut(&h_card) else {
        return ERROR_INVALID_HANDLE;
    };
    conn.in_transaction = true;
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardEndTransaction(
    h_card: SCARDHANDLE,
    _dw_disposition: DWORD,
) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = st.connections.get_mut(&h_card) else {
        return ERROR_INVALID_HANDLE;
    };
    if !conn.in_transaction {
        return SCARD_E_NOT_TRANSACTED;
    }
    conn.in_transaction = false;
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardTransmit(
    h_card: SCARDHANDLE,
    pio_send_pci: *const SCARD_IO_REQUEST,
    _pb_send_buffer: *const BYTE,
    _cb_send_length: DWORD,
    _pio_recv_pci: *mut SCARD_IO_REQUEST,
    _pb_recv_buffer: *mut BYTE,
    pcb_recv_length: *mut DWORD,
) -> LONG {
    if pcb_recv_length.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = st.connections.get(&h_card) else {
        return ERROR_INVALID_HANDLE;
    };
    if !pio_send_pci.is_null() {
        let req = ptr::read_unaligned(pio_send_pci);
        if conn.protocol != SCARD_PROTOCOL_UNDEFINED && (req.dwProtocol & conn.protocol) == 0 {
            return SCARD_E_PROTO_MISMATCH;
        }
    }
    let _ = (SCARD_E_INVALID_HANDLE, SCARD_F_INTERNAL_ERROR, SCARD_E_UNKNOWN_CARD);
    SCARD_E_NO_SMARTCARD
}

pub unsafe extern "win64" fn SCardControl(
    h_card: SCARDHANDLE,
    _dw_control_code: DWORD,
    _lp_in_buffer: LPCVOID,
    _n_in_buffer_size: DWORD,
    _lp_out_buffer: LPVOID,
    _n_out_buffer_size: DWORD,
    lp_bytes_returned: *mut DWORD,
) -> LONG {
    if lp_bytes_returned.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.connections.contains_key(&h_card) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(lp_bytes_returned, 0);
    SCARD_E_UNSUPPORTED_FEATURE
}

pub unsafe extern "win64" fn SCardGetAttrib(
    h_card: SCARDHANDLE,
    dw_attr_id: DWORD,
    pb_attr: *mut BYTE,
    pcb_attr_len: *mut DWORD,
) -> LONG {
    if pcb_attr_len.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let (ctx, val_opt) = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = st.connections.get(&h_card) else {
            return ERROR_INVALID_HANDLE;
        };
        (conn.context, conn.attrs.get(&dw_attr_id).cloned())
    };
    let Some(val) = val_opt else {
        return SCARD_E_UNSUPPORTED_FEATURE;
    };
    let needed = val.len() as DWORD;
    let cur = ptr::read_unaligned(pcb_attr_len);
    if cur == SCARD_AUTOALLOCATE {
        if pb_attr.is_null() {
            return SCARD_E_INVALID_PARAMETER;
        }
        let mem = HeapAlloc(process_heap(), 0, val.len().max(1));
        if mem.is_null() {
            return SCARD_E_NO_MEMORY;
        }
        if !val.is_empty() {
            ptr::copy_nonoverlapping(val.as_ptr(), mem as *mut u8, val.len());
        }
        {
            let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = st.contexts.get_mut(&ctx) {
                c.auto_allocs.insert(mem as usize);
            }
        }
        ptr::write_unaligned(pb_attr as *mut *mut BYTE, mem as *mut BYTE);
        ptr::write_unaligned(pcb_attr_len, needed);
        return SCARD_S_SUCCESS;
    }
    if pb_attr.is_null() {
        ptr::write_unaligned(pcb_attr_len, needed);
        return SCARD_S_SUCCESS;
    }
    if cur < needed {
        ptr::write_unaligned(pcb_attr_len, needed);
        return SCARD_E_INSUFFICIENT_BUFFER;
    }
    if !val.is_empty() {
        ptr::copy_nonoverlapping(val.as_ptr(), pb_attr, val.len());
    }
    ptr::write_unaligned(pcb_attr_len, needed);
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardSetAttrib(
    h_card: SCARDHANDLE,
    dw_attr_id: DWORD,
    pb_attr: *const BYTE,
    cb_attr_len: DWORD,
) -> LONG {
    let mut st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = st.connections.get_mut(&h_card) else {
        return ERROR_INVALID_HANDLE;
    };
    if cb_attr_len > 0 && pb_attr.is_null() {
        return SCARD_E_INVALID_PARAMETER;
    }
    let data = if cb_attr_len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(pb_attr, cb_attr_len as usize).to_vec()
    };
    conn.attrs.insert(dw_attr_id, data);
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardStatusA(
    h_card: SCARDHANDLE,
    msz_reader_names: LPSTR,
    pcch_reader_len: *mut DWORD,
    pdw_state: *mut DWORD,
    pdw_protocol: *mut DWORD,
    _pb_atr: *mut BYTE,
    pcb_atr_len: *mut DWORD,
) -> LONG {
    let (ctx, reader, proto) = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = st.connections.get(&h_card) else {
            return ERROR_INVALID_HANDLE;
        };
        (conn.context, conn.reader.clone(), conn.protocol)
    };
    if !pcch_reader_len.is_null() {
        let rc = write_multisz_a(ctx, &[reader], msz_reader_names, pcch_reader_len);
        if rc != SCARD_S_SUCCESS {
            return rc;
        }
    }
    if !pdw_state.is_null() {
        ptr::write_unaligned(pdw_state, SCARD_ABSENT);
    }
    if !pdw_protocol.is_null() {
        ptr::write_unaligned(pdw_protocol, proto);
    }
    if !pcb_atr_len.is_null() {
        ptr::write_unaligned(pcb_atr_len, 0);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardStatusW(
    h_card: SCARDHANDLE,
    msz_reader_names: LPWSTR,
    pcch_reader_len: *mut DWORD,
    pdw_state: *mut DWORD,
    pdw_protocol: *mut DWORD,
    _pb_atr: *mut BYTE,
    pcb_atr_len: *mut DWORD,
) -> LONG {
    let (ctx, reader, proto) = {
        let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = st.connections.get(&h_card) else {
            return ERROR_INVALID_HANDLE;
        };
        (conn.context, conn.reader.clone(), conn.protocol)
    };
    if !pcch_reader_len.is_null() {
        let rc = write_multisz_w(ctx, &[reader], msz_reader_names, pcch_reader_len);
        if rc != SCARD_S_SUCCESS {
            return rc;
        }
    }
    if !pdw_state.is_null() {
        ptr::write_unaligned(pdw_state, SCARD_ABSENT);
    }
    if !pdw_protocol.is_null() {
        ptr::write_unaligned(pdw_protocol, proto);
    }
    if !pcb_atr_len.is_null() {
        ptr::write_unaligned(pcb_atr_len, 0);
    }
    SCARD_S_SUCCESS
}

pub unsafe extern "win64" fn SCardState(
    h_card: SCARDHANDLE,
    pdw_state: *mut DWORD,
    pdw_protocol: *mut DWORD,
    _pb_atr: *mut BYTE,
    pcb_atr_len: *mut DWORD,
) -> LONG {
    let st = scard_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = st.connections.get(&h_card) else {
        return ERROR_INVALID_HANDLE;
    };
    if !pdw_state.is_null() {
        ptr::write_unaligned(pdw_state, SCARD_ABSENT);
    }
    if !pdw_protocol.is_null() {
        ptr::write_unaligned(pdw_protocol, conn.protocol);
    }
    if !pcb_atr_len.is_null() {
        ptr::write_unaligned(pcb_atr_len, 0);
    }
    SCARD_S_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_pci_data_present_in_winscard_table() {
        for sym in [
            "SCardEstablishContext",
            "SCardReleaseContext",
            "SCardIsValidContext",
            "SCardListReadersA",
            "SCardListReadersW",
            "SCardListReaderGroupsA",
            "SCardListReaderGroupsW",
            "SCardConnectA",
            "SCardConnectW",
            "SCardDisconnect",
            "SCardTransmit",
            "SCardGetStatusChangeA",
            "SCardGetStatusChangeW",
            "SCardCancel",
            "SCardFreeMemory",
            "SCardStatusA",
            "SCardStatusW",
            "g_rgSCardT0Pci",
            "g_rgSCardT1Pci",
            "g_rgSCardRawPci",
        ] {
            assert!(
                crate::lookup("winscard.dll", sym).is_some(),
                "missing winscard.dll!{sym}"
            );
        }
        unsafe {
            let t0 = crate::lookup("winscard.dll", "g_rgSCardT0Pci").unwrap() as *const SCARD_IO_REQUEST;
            let t1 = crate::lookup("winscard.dll", "g_rgSCardT1Pci").unwrap() as *const SCARD_IO_REQUEST;
            let raw = crate::lookup("winscard.dll", "g_rgSCardRawPci").unwrap() as *const SCARD_IO_REQUEST;
            assert_eq!(ptr::read_unaligned(t0), SCARD_IO_REQUEST { dwProtocol: 1, cbPciLength: 8 });
            assert_eq!(ptr::read_unaligned(t1), SCARD_IO_REQUEST { dwProtocol: 2, cbPciLength: 8 });
            assert_eq!(ptr::read_unaligned(raw), SCARD_IO_REQUEST { dwProtocol: 0x10000, cbPciLength: 8 });
        }
    }

    #[test]
    fn context_readers_autoallocate_status_and_direct_connect() {
        unsafe {
            let mut ctx: SCARDCONTEXT = 0;
            assert_eq!(
                SCardEstablishContext(SCARD_SCOPE_USER, ptr::null(), ptr::null(), &mut ctx),
                SCARD_S_SUCCESS
            );
            assert_eq!(SCardIsValidContext(ctx), SCARD_S_SUCCESS);
            assert_eq!(SCardIsValidContext(0xDEAD_BEEF), ERROR_INVALID_HANDLE);

            // Groups with SCARD_AUTOALLOCATE
            let mut grp_ptr: LPSTR = ptr::null_mut();
            let mut grp_len: DWORD = SCARD_AUTOALLOCATE;
            assert_eq!(
                SCardListReaderGroupsA(ctx, (&mut grp_ptr) as *mut LPSTR as LPSTR, &mut grp_len),
                SCARD_S_SUCCESS
            );
            assert!(!grp_ptr.is_null());
            assert_eq!(strings::from_ansi(grp_ptr), DEFAULT_READER_GROUP);
            assert_eq!(SCardFreeMemory(ctx, grp_ptr as LPCVOID), SCARD_S_SUCCESS);

            // Introduce a virtual reader, list it, check status change, direct connect & attributes
            let rname = b"Virtual PCSC Reader 0\0";
            assert_eq!(SCardIntroduceReaderA(ctx, rname.as_ptr(), ptr::null()), SCARD_S_SUCCESS);

            let mut r_ptr: LPWSTR = ptr::null_mut();
            let mut r_len: DWORD = SCARD_AUTOALLOCATE;
            assert_eq!(
                SCardListReadersW(ctx, ptr::null(), (&mut r_ptr) as *mut LPWSTR as LPWSTR, &mut r_len),
                SCARD_S_SUCCESS
            );
            assert_eq!(strings::from_wide(r_ptr), "Virtual PCSC Reader 0");
            assert_eq!(SCardFreeMemory(ctx, r_ptr as LPCVOID), SCARD_S_SUCCESS);

            let mut rs = SCARD_READERSTATEA {
                szReader: rname.as_ptr(),
                pvUserData: ptr::null_mut(),
                dwCurrentState: 0,
                dwEventState: 0,
                cbAtr: 0,
                rgbAtr: [0; 36],
            };
            assert_eq!(SCardGetStatusChangeA(ctx, 0, &mut rs, 1), SCARD_S_SUCCESS);
            assert_eq!(rs.dwEventState, SCARD_STATE_EMPTY | SCARD_STATE_CHANGED);

            let mut card: SCARDHANDLE = 0;
            let mut proto: DWORD = 0;
            assert_eq!(
                SCardConnectA(ctx, rname.as_ptr(), SCARD_SHARE_DIRECT, SCARD_PROTOCOL_T1, &mut card, &mut proto),
                SCARD_S_SUCCESS
            );
            assert_eq!(proto, SCARD_PROTOCOL_T1);

            let mut attr_buf = [0u8; 64];
            let mut attr_len: DWORD = attr_buf.len() as DWORD;
            assert_eq!(SCardGetAttrib(card, SCARD_ATTR_VENDOR_NAME, attr_buf.as_mut_ptr(), &mut attr_len), SCARD_S_SUCCESS);
            assert_eq!(strings::from_ansi(attr_buf.as_ptr()), "Virtual PC/SC");

            let mut recv_len: DWORD = 16;
            assert_eq!(
                SCardTransmit(card, &g_rgSCardT1Pci, ptr::null(), 0, ptr::null_mut(), ptr::null_mut(), &mut recv_len),
                SCARD_E_NO_SMARTCARD
            );
            assert_eq!(SCardDisconnect(card, 0), SCARD_S_SUCCESS);
            assert_eq!(SCardForgetReaderA(ctx, rname.as_ptr()), SCARD_S_SUCCESS);

            assert_eq!(SCardCancel(ctx), SCARD_S_SUCCESS);
            assert_eq!(SCardGetStatusChangeA(ctx, 0, &mut rs, 1), SCARD_E_CANCELLED);

            assert_eq!(SCardReleaseContext(ctx), SCARD_S_SUCCESS);
            assert_eq!(SCardIsValidContext(ctx), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn parse_multisz_non_utf8_and_surrogates() {
        unsafe {
            // Non-UTF-8 CP1252 byte 0xE9 expands to 3 UTF-8 bytes (U+FFFD) under from_utf8_lossy;
            // advancing by raw guest byte strlen+1 must land cleanly on "Second\0\0".
            let multi_a: &[u8] = b"Caf\xe9\0Second\0\0";
            let parsed_a = parse_multisz_a(multi_a.as_ptr());
            assert_eq!(parsed_a.len(), 2);
            assert_eq!(parsed_a[1], "Second");

            // Lone UTF-16 surrogate 0xD800 + second entry must advance by raw wcslen+1.
            let multi_w: &[u16] = &[b'A' as u16, 0xD800, 0, b'B' as u16, 0, 0];
            let parsed_w = parse_multisz_w(multi_w.as_ptr());
            assert_eq!(parsed_w.len(), 2);
            assert_eq!(parsed_w[1], "B");
        }
    }
}
