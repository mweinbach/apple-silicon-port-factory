// Ported from Wine 11.23 dlls/wsnmp32/ and include/winsnmp.h (LGPL-2.1-or-later)
//! `wsnmp32.dll`: WinSNMP v2.0 API.
//!
//! Implements startup/cleanup, translate & retransmit modes, session handles,
//! entity & context string conversion, OID string/copy/compare helpers,
//! variable-binding list (VBL) CRUD, PDU creation/query/mutation, and
//! per-session error tracking.

use crate::heap::process_heap;
use crate::kernel32::memory::{HeapAlloc, HeapFree};
use crate::strings;
use crate::types::{DWORD, HANDLE, HWND, INT, LPCSTR, LPSTR, LPVOID, UINT};
use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub type smiUINT32 = UINT;
pub type smiINT32 = INT;
pub type SNMPAPI_STATUS = smiUINT32;
pub type HSNMP_SESSION = HANDLE;
pub type HSNMP_ENTITY = HANDLE;
pub type HSNMP_CONTEXT = HANDLE;
pub type HSNMP_PDU = HANDLE;
pub type HSNMP_VBL = HANDLE;

const SNMPAPI_FAILURE: SNMPAPI_STATUS = 0;
const SNMPAPI_SUCCESS: SNMPAPI_STATUS = 1;

const SNMPAPI_V2_SUPPORT: smiUINT32 = 2;
const SNMPAPI_TRANSLATED: smiUINT32 = 0;
const SNMPAPI_UNTRANSLATED_V1: smiUINT32 = 1;
const SNMPAPI_UNTRANSLATED_V2: smiUINT32 = 2;
const SNMPAPI_OFF: smiUINT32 = 0;
const SNMPAPI_ON: smiUINT32 = 1;

const SNMPAPI_ALLOC_ERROR: smiUINT32 = 2;
const SNMPAPI_CONTEXT_INVALID: smiUINT32 = 3;
const SNMPAPI_ENTITY_INVALID: smiUINT32 = 5;
const SNMPAPI_INDEX_INVALID: smiUINT32 = 6;
const SNMPAPI_NOOP: smiUINT32 = 8;
const SNMPAPI_OID_INVALID: smiUINT32 = 9;
const SNMPAPI_OPERATION_INVALID: smiUINT32 = 10;
const SNMPAPI_OUTPUT_TRUNCATED: smiUINT32 = 11;
const SNMPAPI_PDU_INVALID: smiUINT32 = 12;
const SNMPAPI_SESSION_INVALID: smiUINT32 = 13;
const SNMPAPI_SYNTAX_INVALID: smiUINT32 = 14;
const SNMPAPI_VBL_INVALID: smiUINT32 = 15;
const SNMPAPI_MODE_INVALID: smiUINT32 = 16;
const SNMPAPI_SIZE_INVALID: smiUINT32 = 17;
const SNMPAPI_NOT_INITIALIZED: smiUINT32 = 18;
const SNMPAPI_MESSAGE_INVALID: smiUINT32 = 19;
const SNMPAPI_OTHER_ERROR: smiUINT32 = 99;

const SNMP_SYNTAX_OCTETS: smiUINT32 = 0x04;
const SNMP_SYNTAX_NULL: smiUINT32 = 0x05;
const SNMP_SYNTAX_OID: smiUINT32 = 0x06;
const SNMP_SYNTAX_INT32: smiUINT32 = 0x02;
const SNMP_SYNTAX_UINT32: smiUINT32 = 0x47;
const SNMP_SYNTAX_CNTR32: smiUINT32 = 0x41;
const SNMP_SYNTAX_GAUGE32: smiUINT32 = 0x42;
const SNMP_SYNTAX_TIMETICKS: smiUINT32 = 0x43;
const SNMP_SYNTAX_IPADDR: smiUINT32 = 0x40;
const SNMP_SYNTAX_OPAQUE: smiUINT32 = 0x44;
const SNMP_SYNTAX_CNTR64: smiUINT32 = 0x46;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct smiOID {
    pub len: smiUINT32,
    pub _pad: smiUINT32,
    pub ptr: *mut smiUINT32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct smiOCTETS {
    pub len: smiUINT32,
    pub _pad: smiUINT32,
    pub ptr: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct smiVALUE {
    pub syntax: smiUINT32,
    pub _pad: smiUINT32,
    pub value: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct smiVENDORINFO {
    pub vendorName: [u8; 64],
    pub vendorContact: [u8; 64],
    pub vendorVersionId: [u8; 32],
    pub vendorVersionDate: [u8; 32],
    pub vendorEnterprise: smiUINT32,
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "_SnmpConveyAgentAddress@4",
        ptr: crate::Ptr(SnmpConveyAgentAddress as *const ()),
    },
    crate::Export {
        name: "_SnmpSetAgentAddress@4",
        ptr: crate::Ptr(SnmpSetAgentAddress as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (100, "SnmpGetTranslateMode"),
    (101, "SnmpSetTranslateMode"),
    (102, "SnmpGetRetransmitMode"),
    (103, "SnmpSetRetransmitMode"),
    (104, "SnmpGetTimeout"),
    (105, "SnmpSetTimeout"),
    (106, "SnmpSetRetry"),
    (107, "SnmpGetRetry"),
    (108, "_SnmpConveyAgentAddress@4"),
    (109, "_SnmpSetAgentAddress@4"),
    (120, "SnmpGetVendorInfo"),
    (200, "SnmpStartup"),
    (201, "SnmpCleanup"),
    (202, "SnmpOpen"),
    (203, "SnmpClose"),
    (204, "SnmpSendMsg"),
    (205, "SnmpRecvMsg"),
    (206, "SnmpRegister"),
    (220, "SnmpCreateSession"),
    (221, "SnmpListen"),
    (222, "SnmpCancelMsg"),
    (300, "SnmpStrToEntity"),
    (301, "SnmpEntityToStr"),
    (302, "SnmpFreeEntity"),
    (320, "SnmpSetPort"),
    (400, "SnmpStrToContext"),
    (401, "SnmpContextToStr"),
    (402, "SnmpFreeContext"),
    (500, "SnmpCreatePdu"),
    (501, "SnmpGetPduData"),
    (502, "SnmpSetPduData"),
    (503, "SnmpDuplicatePdu"),
    (504, "SnmpFreePdu"),
    (600, "SnmpCreateVbl"),
    (601, "SnmpDuplicateVbl"),
    (602, "SnmpFreeVbl"),
    (603, "SnmpCountVbl"),
    (604, "SnmpGetVb"),
    (605, "SnmpSetVb"),
    (606, "SnmpDeleteVb"),
    (900, "SnmpFreeDescriptor"),
    (901, "SnmpEncodeMsg"),
    (902, "SnmpDecodeMsg"),
    (903, "SnmpStrToOid"),
    (904, "SnmpOidToStr"),
    (905, "SnmpOidCopy"),
    (906, "SnmpOidCompare"),
    (999, "SnmpGetLastError"),
];

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x5A00_0001);
static TRANSLATE_MODE: AtomicU32 = AtomicU32::new(SNMPAPI_UNTRANSLATED_V1);
static RETRANSMIT_MODE: AtomicU32 = AtomicU32::new(SNMPAPI_ON);
static LAST_GLOBAL_ERROR: AtomicU32 = AtomicU32::new(0);

fn alloc_handle() -> usize {
    NEXT_HANDLE.fetch_add(1, Ordering::AcqRel)
}

#[derive(Clone)]
struct StoredValue {
    syntax: smiUINT32,
    raw: [u8; 16],
    bytes: Vec<u8>,
    oids: Vec<smiUINT32>,
}

impl StoredValue {
    fn null_val() -> Self {
        Self { syntax: SNMP_SYNTAX_NULL, raw: [0; 16], bytes: Vec::new(), oids: Vec::new() }
    }
}

struct SessionEntry {
    last_error: smiUINT32,
}

struct EntityEntry {
    session: usize,
    addr: String,
    port: smiUINT32,
    timeout: smiUINT32,
    retry: smiUINT32,
}

struct ContextEntry {
    session: usize,
    data: Vec<u8>,
}

#[derive(Clone)]
struct VblEntry {
    session: usize,
    items: Vec<(Vec<smiUINT32>, StoredValue)>,
}

#[derive(Clone)]
struct PduEntry {
    session: usize,
    pdu_type: smiINT32,
    request_id: smiINT32,
    error_status: smiINT32,
    error_index: smiINT32,
    vbl: usize,
}

#[derive(Default)]
struct WsnmpState {
    init_count: u32,
    sessions: HashMap<usize, SessionEntry>,
    entities: HashMap<usize, EntityEntry>,
    contexts: HashMap<usize, ContextEntry>,
    vbls: HashMap<usize, VblEntry>,
    pdus: HashMap<usize, PduEntry>,
}

fn wsnmp_state() -> &'static Mutex<WsnmpState> {
    static STATE: OnceLock<Mutex<WsnmpState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WsnmpState::default()))
}

fn set_session_error(st: &mut WsnmpState, session: HSNMP_SESSION, err: smiUINT32) {
    LAST_GLOBAL_ERROR.store(err, Ordering::Relaxed);
    if let Some(s) = st.sessions.get_mut(&(session as usize)) {
        s.last_error = err;
    }
}

unsafe fn alloc_oid_out(src: &[smiUINT32], dst: *mut smiOID) -> bool {
    if dst.is_null() {
        return false;
    }
    let bytes = src.len() * 4;
    let mem = HeapAlloc(process_heap(), 0, bytes.max(4)) as *mut smiUINT32;
    if mem.is_null() {
        return false;
    }
    if bytes > 0 {
        ptr::copy_nonoverlapping(src.as_ptr() as *const u8, mem as *mut u8, bytes);
    }
    ptr::write_unaligned(dst, smiOID { len: src.len() as smiUINT32, _pad: 0, ptr: mem });
    true
}

unsafe fn read_smi_value(v: *const smiVALUE) -> StoredValue {
    if v.is_null() {
        return StoredValue::null_val();
    }
    let sv = ptr::read_unaligned(v);
    let mut stored = StoredValue {
        syntax: sv.syntax,
        raw: sv.value,
        bytes: Vec::new(),
        oids: Vec::new(),
    };
    match sv.syntax {
        SNMP_SYNTAX_OCTETS | SNMP_SYNTAX_IPADDR | SNMP_SYNTAX_OPAQUE => {
            let oct = ptr::read_unaligned(sv.value.as_ptr() as *const smiOCTETS);
            if oct.len > 0 && !oct.ptr.is_null() {
                stored.bytes = std::slice::from_raw_parts(oct.ptr, oct.len as usize).to_vec();
            }
        }
        SNMP_SYNTAX_OID => {
            let oid = ptr::read_unaligned(sv.value.as_ptr() as *const smiOID);
            if oid.len > 0 && !oid.ptr.is_null() {
                for i in 0..(oid.len as usize) {
                    stored.oids.push(ptr::read_unaligned(oid.ptr.add(i)));
                }
            }
        }
        _ => {}
    }
    stored
}

unsafe fn write_smi_value(stored: &StoredValue, dst: *mut smiVALUE) -> bool {
    if dst.is_null() {
        return false;
    }
    let mut out = smiVALUE { syntax: stored.syntax, _pad: 0, value: stored.raw };
    match stored.syntax {
        SNMP_SYNTAX_OCTETS | SNMP_SYNTAX_IPADDR | SNMP_SYNTAX_OPAQUE => {
            let mem = HeapAlloc(process_heap(), 0, stored.bytes.len().max(1)) as *mut u8;
            if mem.is_null() {
                return false;
            }
            if !stored.bytes.is_empty() {
                ptr::copy_nonoverlapping(stored.bytes.as_ptr(), mem, stored.bytes.len());
            }
            let oct = smiOCTETS { len: stored.bytes.len() as smiUINT32, _pad: 0, ptr: mem };
            ptr::write_unaligned(out.value.as_mut_ptr() as *mut smiOCTETS, oct);
        }
        SNMP_SYNTAX_OID => {
            let mut oid_out = smiOID { len: 0, _pad: 0, ptr: ptr::null_mut() };
            if !alloc_oid_out(&stored.oids, &mut oid_out) {
                return false;
            }
            ptr::write_unaligned(out.value.as_mut_ptr() as *mut smiOID, oid_out);
        }
        _ => {}
    }
    ptr::write_unaligned(dst, out);
    true
}

// ---------------------------------------------------------------------------
// 1. Startup, Cleanup, Modes & Vendor Info
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpStartup(
    major: *mut smiUINT32,
    minor: *mut smiUINT32,
    level: *mut smiUINT32,
    translate_mode: *mut smiUINT32,
    retransmit_mode: *mut smiUINT32,
) -> SNMPAPI_STATUS {
    {
        let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
        st.init_count = st.init_count.saturating_add(1);
    }
    if !major.is_null() {
        ptr::write_unaligned(major, 2);
    }
    if !minor.is_null() {
        ptr::write_unaligned(minor, 0);
    }
    if !level.is_null() {
        ptr::write_unaligned(level, SNMPAPI_V2_SUPPORT);
    }
    if !translate_mode.is_null() {
        ptr::write_unaligned(translate_mode, TRANSLATE_MODE.load(Ordering::Relaxed));
    }
    if !retransmit_mode.is_null() {
        ptr::write_unaligned(retransmit_mode, RETRANSMIT_MODE.load(Ordering::Relaxed));
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpCleanup() -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.init_count > 0 {
        st.init_count -= 1;
    }
    if st.init_count == 0 {
        st.sessions.clear();
        st.entities.clear();
        st.contexts.clear();
        st.vbls.clear();
        st.pdus.clear();
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpGetTranslateMode(mode: *mut smiUINT32) -> SNMPAPI_STATUS {
    if mode.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_MODE_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    ptr::write_unaligned(mode, TRANSLATE_MODE.load(Ordering::Relaxed));
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetTranslateMode(mode: smiUINT32) -> SNMPAPI_STATUS {
    if mode != SNMPAPI_TRANSLATED
        && mode != SNMPAPI_UNTRANSLATED_V1
        && mode != SNMPAPI_UNTRANSLATED_V2
    {
        LAST_GLOBAL_ERROR.store(SNMPAPI_MODE_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    TRANSLATE_MODE.store(mode, Ordering::Relaxed);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpGetRetransmitMode(mode: *mut smiUINT32) -> SNMPAPI_STATUS {
    if mode.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_MODE_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    ptr::write_unaligned(mode, RETRANSMIT_MODE.load(Ordering::Relaxed));
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetRetransmitMode(mode: smiUINT32) -> SNMPAPI_STATUS {
    if mode != SNMPAPI_OFF && mode != SNMPAPI_ON {
        LAST_GLOBAL_ERROR.store(SNMPAPI_MODE_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    RETRANSMIT_MODE.store(mode, Ordering::Relaxed);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpGetVendorInfo(info: *mut smiVENDORINFO) -> SNMPAPI_STATUS {
    if info.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_SIZE_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let mut out = smiVENDORINFO {
        vendorName: [0; 64],
        vendorContact: [0; 64],
        vendorVersionId: [0; 32],
        vendorVersionDate: [0; 32],
        vendorEnterprise: 311,
    };
    let copy_into = |dst: &mut [u8], s: &[u8]| {
        let n = s.len().min(dst.len() - 1);
        dst[..n].copy_from_slice(&s[..n]);
    };
    copy_into(&mut out.vendorName, b"WinSNMP Compatible Runtime");
    copy_into(&mut out.vendorContact, b"localhost");
    copy_into(&mut out.vendorVersionId, b"2.0");
    copy_into(&mut out.vendorVersionDate, b"2026-01-01");
    ptr::write_unaligned(info, out);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpGetLastError(session: HSNMP_SESSION) -> SNMPAPI_STATUS {
    if session.is_null() {
        return LAST_GLOBAL_ERROR.load(Ordering::Relaxed);
    }
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sessions
        .get(&(session as usize))
        .map_or(SNMPAPI_SESSION_INVALID, |s| s.last_error)
}

// ---------------------------------------------------------------------------
// 2. Sessions, Entities & Contexts
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpOpen(_hwnd: HWND, _wmsg: UINT) -> HSNMP_SESSION {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.init_count == 0 {
        LAST_GLOBAL_ERROR.store(SNMPAPI_NOT_INITIALIZED, Ordering::Relaxed);
        return ptr::null_mut();
    }
    let h = alloc_handle();
    st.sessions.insert(h, SessionEntry { last_error: 0 });
    h as HSNMP_SESSION
}

pub unsafe extern "win64" fn SnmpCreateSession(
    hwnd: HWND,
    wmsg: UINT,
    _cb: LPVOID,
    _client_data: LPVOID,
) -> HSNMP_SESSION {
    SnmpOpen(hwnd, wmsg)
}

pub unsafe extern "win64" fn SnmpClose(session: HSNMP_SESSION) -> SNMPAPI_STATUS {
    let key = session as usize;
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.sessions.remove(&key).is_none() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_SESSION_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    st.entities.retain(|_, e| e.session != key);
    st.contexts.retain(|_, c| c.session != key);
    st.vbls.retain(|_, v| v.session != key);
    st.pdus.retain(|_, p| p.session != key);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpStrToEntity(
    session: HSNMP_SESSION,
    string: LPCSTR,
) -> HSNMP_ENTITY {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return ptr::null_mut();
    }
    if string.is_null() {
        set_session_error(&mut st, session, SNMPAPI_ENTITY_INVALID);
        return ptr::null_mut();
    }
    let h = alloc_handle();
    st.entities.insert(
        h,
        EntityEntry {
            session: session as usize,
            addr: strings::from_ansi(string),
            port: 161,
            timeout: 100,
            retry: 3,
        },
    );
    h as HSNMP_ENTITY
}

pub unsafe extern "win64" fn SnmpEntityToStr(
    entity: HSNMP_ENTITY,
    size: smiUINT32,
    string: LPSTR,
) -> SNMPAPI_STATUS {
    if string.is_null() || size == 0 {
        LAST_GLOBAL_ERROR.store(SNMPAPI_SIZE_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = st.entities.get(&(entity as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    let b = e.addr.as_bytes();
    if b.len() + 1 > size as usize {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OUTPUT_TRUNCATED, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    ptr::copy_nonoverlapping(b.as_ptr(), string, b.len());
    ptr::write_unaligned(string.add(b.len()), 0);
    (b.len() + 1) as SNMPAPI_STATUS
}

pub unsafe extern "win64" fn SnmpFreeEntity(entity: HSNMP_ENTITY) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.entities.remove(&(entity as usize)).is_some() {
        SNMPAPI_SUCCESS
    } else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        SNMPAPI_FAILURE
    }
}

pub unsafe extern "win64" fn SnmpSetPort(entity: HSNMP_ENTITY, port: UINT) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = st.entities.get_mut(&(entity as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    e.port = port;
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpGetTimeout(
    entity: HSNMP_ENTITY,
    policy: *mut smiUINT32,
    actual: *mut smiUINT32,
) -> SNMPAPI_STATUS {
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = st.entities.get(&(entity as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    if !policy.is_null() {
        ptr::write_unaligned(policy, e.timeout);
    }
    if !actual.is_null() {
        ptr::write_unaligned(actual, e.timeout);
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetTimeout(
    entity: HSNMP_ENTITY,
    timeout: smiUINT32,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = st.entities.get_mut(&(entity as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    e.timeout = timeout;
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpGetRetry(
    entity: HSNMP_ENTITY,
    policy: *mut smiUINT32,
    actual: *mut smiUINT32,
) -> SNMPAPI_STATUS {
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = st.entities.get(&(entity as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    if !policy.is_null() {
        ptr::write_unaligned(policy, e.retry);
    }
    if !actual.is_null() {
        ptr::write_unaligned(actual, e.retry);
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetRetry(
    entity: HSNMP_ENTITY,
    retry: smiUINT32,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = st.entities.get_mut(&(entity as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    e.retry = retry;
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpStrToContext(
    session: HSNMP_SESSION,
    string: *const smiOCTETS,
) -> HSNMP_CONTEXT {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return ptr::null_mut();
    }
    if string.is_null() {
        set_session_error(&mut st, session, SNMPAPI_CONTEXT_INVALID);
        return ptr::null_mut();
    }
    let oct = ptr::read_unaligned(string);
    let data = if oct.len == 0 || oct.ptr.is_null() {
        Vec::new()
    } else {
        std::slice::from_raw_parts(oct.ptr, oct.len as usize).to_vec()
    };
    let h = alloc_handle();
    st.contexts.insert(h, ContextEntry { session: session as usize, data });
    h as HSNMP_CONTEXT
}

pub unsafe extern "win64" fn SnmpContextToStr(
    context: HSNMP_CONTEXT,
    string: *mut smiOCTETS,
) -> SNMPAPI_STATUS {
    if string.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_CONTEXT_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let data = {
        let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = st.contexts.get(&(context as usize)) else {
            LAST_GLOBAL_ERROR.store(SNMPAPI_CONTEXT_INVALID, Ordering::Relaxed);
            return SNMPAPI_FAILURE;
        };
        c.data.clone()
    };
    let mem = HeapAlloc(process_heap(), 0, data.len().max(1)) as *mut u8;
    if mem.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ALLOC_ERROR, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    if !data.is_empty() {
        ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
    }
    ptr::write_unaligned(string, smiOCTETS { len: data.len() as smiUINT32, _pad: 0, ptr: mem });
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpFreeContext(context: HSNMP_CONTEXT) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.contexts.remove(&(context as usize)).is_some() {
        SNMPAPI_SUCCESS
    } else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_CONTEXT_INVALID, Ordering::Relaxed);
        SNMPAPI_FAILURE
    }
}

// ---------------------------------------------------------------------------
// 3. Variable Binding Lists (VBL) & PDUs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpCreateVbl(
    session: HSNMP_SESSION,
    name: *const smiOID,
    value: *const smiVALUE,
) -> HSNMP_VBL {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return ptr::null_mut();
    }
    let mut items = Vec::new();
    if !name.is_null() {
        let o = ptr::read_unaligned(name);
        let mut ids = Vec::with_capacity(o.len as usize);
        if o.len > 0 && !o.ptr.is_null() {
            for i in 0..(o.len as usize) {
                ids.push(ptr::read_unaligned(o.ptr.add(i)));
            }
        }
        items.push((ids, read_smi_value(value)));
    }
    let h = alloc_handle();
    st.vbls.insert(h, VblEntry { session: session as usize, items });
    h as HSNMP_VBL
}

pub unsafe extern "win64" fn SnmpDuplicateVbl(
    session: HSNMP_SESSION,
    vbl: HSNMP_VBL,
) -> HSNMP_VBL {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return ptr::null_mut();
    }
    let Some(mut dup) = st.vbls.get(&(vbl as usize)).cloned() else {
        set_session_error(&mut st, session, SNMPAPI_VBL_INVALID);
        return ptr::null_mut();
    };
    dup.session = session as usize;
    let h = alloc_handle();
    st.vbls.insert(h, dup);
    h as HSNMP_VBL
}

pub unsafe extern "win64" fn SnmpFreeVbl(vbl: HSNMP_VBL) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.vbls.remove(&(vbl as usize)).is_some() {
        SNMPAPI_SUCCESS
    } else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_VBL_INVALID, Ordering::Relaxed);
        SNMPAPI_FAILURE
    }
}

pub unsafe extern "win64" fn SnmpCountVbl(vbl: HSNMP_VBL) -> SNMPAPI_STATUS {
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.vbls.get(&(vbl as usize)) {
        Some(v) => v.items.len() as SNMPAPI_STATUS,
        None => {
            LAST_GLOBAL_ERROR.store(SNMPAPI_VBL_INVALID, Ordering::Relaxed);
            SNMPAPI_FAILURE
        }
    }
}

pub unsafe extern "win64" fn SnmpGetVb(
    vbl: HSNMP_VBL,
    index: smiUINT32,
    name: *mut smiOID,
    value: *mut smiVALUE,
) -> SNMPAPI_STATUS {
    let item = {
        let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(v) = st.vbls.get(&(vbl as usize)) else {
            LAST_GLOBAL_ERROR.store(SNMPAPI_VBL_INVALID, Ordering::Relaxed);
            return SNMPAPI_FAILURE;
        };
        if index == 0 || (index as usize) > v.items.len() {
            LAST_GLOBAL_ERROR.store(SNMPAPI_INDEX_INVALID, Ordering::Relaxed);
            return SNMPAPI_FAILURE;
        }
        v.items[(index - 1) as usize].clone()
    };
    if !name.is_null() && !alloc_oid_out(&item.0, name) {
        return SNMPAPI_FAILURE;
    }
    if !value.is_null() && !write_smi_value(&item.1, value) {
        return SNMPAPI_FAILURE;
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetVb(
    vbl: HSNMP_VBL,
    index: smiUINT32,
    name: *const smiOID,
    value: *const smiVALUE,
) -> SNMPAPI_STATUS {
    if name.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let o = ptr::read_unaligned(name);
    let mut ids = Vec::with_capacity(o.len as usize);
    if o.len > 0 && !o.ptr.is_null() {
        for i in 0..(o.len as usize) {
            ids.push(ptr::read_unaligned(o.ptr.add(i)));
        }
    }
    let val = read_smi_value(value);
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(v) = st.vbls.get_mut(&(vbl as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_VBL_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    if index == 0 {
        v.items.push((ids, val));
        return v.items.len() as SNMPAPI_STATUS;
    }
    if (index as usize) > v.items.len() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_INDEX_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    v.items[(index - 1) as usize] = (ids, val);
    index
}

pub unsafe extern "win64" fn SnmpDeleteVb(vbl: HSNMP_VBL, index: smiUINT32) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(v) = st.vbls.get_mut(&(vbl as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_VBL_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    if index == 0 || (index as usize) > v.items.len() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_INDEX_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    v.items.remove((index - 1) as usize);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpCreatePdu(
    session: HSNMP_SESSION,
    pdu_type: smiINT32,
    request_id: smiINT32,
    error_status: smiINT32,
    error_index: smiINT32,
    varbindlist: HSNMP_VBL,
) -> HSNMP_PDU {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return ptr::null_mut();
    }
    let h = alloc_handle();
    st.pdus.insert(
        h,
        PduEntry {
            session: session as usize,
            pdu_type,
            request_id,
            error_status,
            error_index,
            vbl: varbindlist as usize,
        },
    );
    h as HSNMP_PDU
}

pub unsafe extern "win64" fn SnmpGetPduData(
    pdu: HSNMP_PDU,
    pdu_type: *mut smiINT32,
    request_id: *mut smiINT32,
    error_status: *mut smiINT32,
    error_index: *mut smiINT32,
    varbindlist: *mut HSNMP_VBL,
) -> SNMPAPI_STATUS {
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.pdus.get(&(pdu as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_PDU_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    if !pdu_type.is_null() {
        ptr::write_unaligned(pdu_type, p.pdu_type);
    }
    if !request_id.is_null() {
        ptr::write_unaligned(request_id, p.request_id);
    }
    if !error_status.is_null() {
        ptr::write_unaligned(error_status, p.error_status);
    }
    if !error_index.is_null() {
        ptr::write_unaligned(error_index, p.error_index);
    }
    if !varbindlist.is_null() {
        ptr::write_unaligned(varbindlist, p.vbl as HSNMP_VBL);
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetPduData(
    pdu: HSNMP_PDU,
    pdu_type: *const smiINT32,
    request_id: *const smiINT32,
    error_status: *const smiINT32,
    error_index: *const smiINT32,
    varbindlist: *const HSNMP_VBL,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = st.pdus.get_mut(&(pdu as usize)) else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_PDU_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    };
    if !pdu_type.is_null() {
        p.pdu_type = ptr::read_unaligned(pdu_type);
    }
    if !request_id.is_null() {
        p.request_id = ptr::read_unaligned(request_id);
    }
    if !error_status.is_null() {
        p.error_status = ptr::read_unaligned(error_status);
    }
    if !error_index.is_null() {
        p.error_index = ptr::read_unaligned(error_index);
    }
    if !varbindlist.is_null() {
        p.vbl = ptr::read_unaligned(varbindlist) as usize;
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpDuplicatePdu(
    session: HSNMP_SESSION,
    pdu: HSNMP_PDU,
) -> HSNMP_PDU {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return ptr::null_mut();
    }
    let Some(mut dup) = st.pdus.get(&(pdu as usize)).cloned() else {
        set_session_error(&mut st, session, SNMPAPI_PDU_INVALID);
        return ptr::null_mut();
    };
    dup.session = session as usize;
    let h = alloc_handle();
    st.pdus.insert(h, dup);
    h as HSNMP_PDU
}

pub unsafe extern "win64" fn SnmpFreePdu(pdu: HSNMP_PDU) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.pdus.remove(&(pdu as usize)).is_some() {
        SNMPAPI_SUCCESS
    } else {
        LAST_GLOBAL_ERROR.store(SNMPAPI_PDU_INVALID, Ordering::Relaxed);
        SNMPAPI_FAILURE
    }
}

// ---------------------------------------------------------------------------
// 4. OID & Descriptor utilities + Transport operations
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpFreeDescriptor(
    syntax: smiUINT32,
    descriptor: *mut smiOCTETS,
) -> SNMPAPI_STATUS {
    if descriptor.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_NOOP, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    match syntax {
        SNMP_SYNTAX_OCTETS | SNMP_SYNTAX_IPADDR | SNMP_SYNTAX_OPAQUE | SNMP_SYNTAX_OID => {
            let oct = ptr::read_unaligned(descriptor);
            if !oct.ptr.is_null() {
                HeapFree(process_heap(), 0, oct.ptr as LPVOID);
            }
            ptr::write_unaligned(descriptor, smiOCTETS { len: 0, _pad: 0, ptr: ptr::null_mut() });
            SNMPAPI_SUCCESS
        }
        _ => {
            LAST_GLOBAL_ERROR.store(SNMPAPI_SYNTAX_INVALID, Ordering::Relaxed);
            SNMPAPI_FAILURE
        }
    }
}

pub unsafe extern "win64" fn SnmpStrToOid(string: LPCSTR, dst_oid: *mut smiOID) -> SNMPAPI_STATUS {
    if string.is_null() || dst_oid.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let s = strings::from_ansi(string);
    let trimmed = s.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let mut ids = Vec::new();
    for part in trimmed.split('.') {
        let Ok(v) = part.parse::<smiUINT32>() else {
            LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
            return SNMPAPI_FAILURE;
        };
        ids.push(v);
    }
    if !alloc_oid_out(&ids, dst_oid) {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ALLOC_ERROR, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    ids.len() as SNMPAPI_STATUS
}

pub unsafe extern "win64" fn SnmpOidToStr(
    src_oid: *const smiOID,
    size: smiUINT32,
    string: LPSTR,
) -> SNMPAPI_STATUS {
    if src_oid.is_null() || string.is_null() || size == 0 {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let o = ptr::read_unaligned(src_oid);
    if o.len == 0 || o.ptr.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let mut s = String::new();
    for i in 0..(o.len as usize) {
        if i > 0 {
            s.push('.');
        }
        s.push_str(&ptr::read_unaligned(o.ptr.add(i)).to_string());
    }
    let b = s.as_bytes();
    if b.len() + 1 > size as usize {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OUTPUT_TRUNCATED, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    ptr::copy_nonoverlapping(b.as_ptr(), string, b.len());
    ptr::write_unaligned(string.add(b.len()), 0);
    (b.len() + 1) as SNMPAPI_STATUS
}

pub unsafe extern "win64" fn SnmpOidCopy(
    src_oid: *const smiOID,
    dst_oid: *mut smiOID,
) -> SNMPAPI_STATUS {
    if src_oid.is_null() || dst_oid.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let o = ptr::read_unaligned(src_oid);
    let mut ids = Vec::with_capacity(o.len as usize);
    if o.len > 0 && !o.ptr.is_null() {
        for i in 0..(o.len as usize) {
            ids.push(ptr::read_unaligned(o.ptr.add(i)));
        }
    }
    if !alloc_oid_out(&ids, dst_oid) {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ALLOC_ERROR, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    ids.len() as SNMPAPI_STATUS
}

pub unsafe extern "win64" fn SnmpOidCompare(
    x_oid: *const smiOID,
    y_oid: *const smiOID,
    maxlen: smiUINT32,
    result: *mut smiINT32,
) -> SNMPAPI_STATUS {
    if x_oid.is_null() || y_oid.is_null() || result.is_null() {
        LAST_GLOBAL_ERROR.store(SNMPAPI_OID_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    let x = ptr::read_unaligned(x_oid);
    let y = ptr::read_unaligned(y_oid);
    let limit = if maxlen == 0 {
        (x.len as usize).max(y.len as usize)
    } else {
        maxlen as usize
    };
    let n = limit.min(x.len as usize).min(y.len as usize);
    for i in 0..n {
        let a = ptr::read_unaligned(x.ptr.add(i));
        let b = ptr::read_unaligned(y.ptr.add(i));
        if a != b {
            ptr::write_unaligned(result, if a < b { -1 } else { 1 });
            return SNMPAPI_SUCCESS;
        }
    }
    if n < limit {
        if x.len < y.len {
            ptr::write_unaligned(result, -1);
            return SNMPAPI_SUCCESS;
        }
        if x.len > y.len {
            ptr::write_unaligned(result, 1);
            return SNMPAPI_SUCCESS;
        }
    }
    ptr::write_unaligned(result, 0);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSendMsg(
    session: HSNMP_SESSION,
    _src: HSNMP_ENTITY,
    _dst: HSNMP_ENTITY,
    _ctx: HSNMP_CONTEXT,
    _pdu: HSNMP_PDU,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    set_session_error(&mut st, session, SNMPAPI_OPERATION_INVALID);
    SNMPAPI_FAILURE
}

pub unsafe extern "win64" fn SnmpRecvMsg(
    session: HSNMP_SESSION,
    _src: *mut HSNMP_ENTITY,
    _dst: *mut HSNMP_ENTITY,
    _ctx: *mut HSNMP_CONTEXT,
    _pdu: *mut HSNMP_PDU,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    set_session_error(&mut st, session, SNMPAPI_MESSAGE_INVALID);
    SNMPAPI_FAILURE
}

pub unsafe extern "win64" fn SnmpRegister(
    session: HSNMP_SESSION,
    _src: HSNMP_ENTITY,
    _dst: HSNMP_ENTITY,
    _ctx: HSNMP_CONTEXT,
    _notif: *const smiOID,
    _state: smiUINT32,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return SNMPAPI_FAILURE;
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpListen(
    entity: HSNMP_ENTITY,
    _status: SNMPAPI_STATUS,
) -> SNMPAPI_STATUS {
    let st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.entities.contains_key(&(entity as usize)) {
        LAST_GLOBAL_ERROR.store(SNMPAPI_ENTITY_INVALID, Ordering::Relaxed);
        return SNMPAPI_FAILURE;
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpCancelMsg(
    session: HSNMP_SESSION,
    _req_id: smiINT32,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&(session as usize)) {
        set_session_error(&mut st, session, SNMPAPI_SESSION_INVALID);
        return SNMPAPI_FAILURE;
    }
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpEncodeMsg(
    session: HSNMP_SESSION,
    _src: HSNMP_ENTITY,
    _dst: HSNMP_ENTITY,
    _ctx: HSNMP_CONTEXT,
    _pdu: HSNMP_PDU,
    _msg_buf: *mut smiOCTETS,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    set_session_error(&mut st, session, SNMPAPI_OTHER_ERROR);
    SNMPAPI_FAILURE
}

pub unsafe extern "win64" fn SnmpDecodeMsg(
    session: HSNMP_SESSION,
    _src: *mut HSNMP_ENTITY,
    _dst: *mut HSNMP_ENTITY,
    _ctx: *mut HSNMP_CONTEXT,
    _pdu: *mut HSNMP_PDU,
    _msg_buf: *const smiOCTETS,
) -> SNMPAPI_STATUS {
    let mut st = wsnmp_state().lock().unwrap_or_else(|e| e.into_inner());
    set_session_error(&mut st, session, SNMPAPI_MESSAGE_INVALID);
    SNMPAPI_FAILURE
}

pub unsafe extern "win64" fn SnmpConveyAgentAddress(_flag: DWORD) -> SNMPAPI_STATUS {
    let _ = (SNMP_SYNTAX_INT32, SNMP_SYNTAX_UINT32, SNMP_SYNTAX_CNTR32, SNMP_SYNTAX_GAUGE32, SNMP_SYNTAX_TIMETICKS, SNMP_SYNTAX_CNTR64);
    SNMPAPI_SUCCESS
}

pub unsafe extern "win64" fn SnmpSetAgentAddress(_addr: LPCSTR) -> SNMPAPI_STATUS {
    SNMPAPI_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_wsnmp32_table() {
        for sym in [
            "SnmpStartup",
            "SnmpCleanup",
            "SnmpOpen",
            "SnmpClose",
            "SnmpGetTranslateMode",
            "SnmpSetTranslateMode",
            "SnmpGetRetransmitMode",
            "SnmpSetRetransmitMode",
            "SnmpStrToEntity",
            "SnmpEntityToStr",
            "SnmpFreeEntity",
            "SnmpStrToContext",
            "SnmpContextToStr",
            "SnmpFreeContext",
            "SnmpCreateVbl",
            "SnmpCountVbl",
            "SnmpGetVb",
            "SnmpSetVb",
            "SnmpFreeVbl",
            "SnmpCreatePdu",
            "SnmpGetPduData",
            "SnmpFreePdu",
            "SnmpStrToOid",
            "SnmpOidToStr",
            "SnmpOidCopy",
            "SnmpOidCompare",
            "SnmpFreeDescriptor",
            "SnmpGetLastError",
        ] {
            assert!(
                crate::lookup("wsnmp32.dll", sym).is_some(),
                "missing wsnmp32.dll!{sym}"
            );
        }
    }

    #[test]
    fn startup_session_oid_vbl_pdu_roundtrip() {
        unsafe {
            let (mut maj, mut min, mut lvl, mut tm, mut rm) = (0u32, 0u32, 0u32, 0u32, 0u32);
            assert_eq!(SnmpStartup(&mut maj, &mut min, &mut lvl, &mut tm, &mut rm), SNMPAPI_SUCCESS);
            assert_eq!((maj, min, lvl), (2, 0, SNMPAPI_V2_SUPPORT));

            let sess = SnmpOpen(ptr::null_mut(), 0);
            assert!(!sess.is_null());

            let ent = SnmpStrToEntity(sess, b"127.0.0.1\0".as_ptr());
            assert!(!ent.is_null());
            let mut buf = [0u8; 32];
            assert!(SnmpEntityToStr(ent, 32, buf.as_mut_ptr()) > 0);
            assert_eq!(strings::from_ansi(buf.as_ptr()), "127.0.0.1");

            let mut oid = smiOID { len: 0, _pad: 0, ptr: ptr::null_mut() };
            assert_eq!(SnmpStrToOid(b"1.3.6.1.2.1.1.1.0\0".as_ptr(), &mut oid), 9);
            let mut oid_str = [0u8; 64];
            assert!(SnmpOidToStr(&oid, 64, oid_str.as_mut_ptr()) > 0);
            assert_eq!(strings::from_ansi(oid_str.as_ptr()), "1.3.6.1.2.1.1.1.0");

            let mut cmp: smiINT32 = 99;
            assert_eq!(SnmpOidCompare(&oid, &oid, 0, &mut cmp), SNMPAPI_SUCCESS);
            assert_eq!(cmp, 0);

            let vbl = SnmpCreateVbl(sess, &oid, ptr::null());
            assert!(!vbl.is_null());
            assert_eq!(SnmpCountVbl(vbl), 1);

            let pdu = SnmpCreatePdu(sess, 0xA0, 123, 0, 0, vbl);
            assert!(!pdu.is_null());
            let mut out_req: smiINT32 = 0;
            assert_eq!(
                SnmpGetPduData(pdu, ptr::null_mut(), &mut out_req, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
                SNMPAPI_SUCCESS
            );
            assert_eq!(out_req, 123);

            assert_eq!(SnmpFreeDescriptor(SNMP_SYNTAX_OID, &mut oid as *mut smiOID as *mut smiOCTETS), SNMPAPI_SUCCESS);
            assert_eq!(SnmpFreePdu(pdu), SNMPAPI_SUCCESS);
            assert_eq!(SnmpFreeVbl(vbl), SNMPAPI_SUCCESS);
            assert_eq!(SnmpFreeEntity(ent), SNMPAPI_SUCCESS);
            assert_eq!(SnmpClose(sess), SNMPAPI_SUCCESS);
            assert_eq!(SnmpCleanup(), SNMPAPI_SUCCESS);
        }
    }
}
