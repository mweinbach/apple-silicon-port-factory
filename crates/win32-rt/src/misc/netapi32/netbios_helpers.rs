//! Process-local guest NetBIOS transport (`netapi32!Netbios` + `NetpNetBios*`).
//!
//! ABI & contract references:
//! - Public `nb30.h` (`NCB` Win64 96-byte layout, `LANA_ENUM`, `ADAPTER_STATUS`,
//!   `NAME_BUFFER`, `SESSION_HEADER`, `SESSION_BUFFER`, `NCB*` command codes,
//!   and `NRC_*` return codes)
//! - OpenNT `public/internal/ds/inc/msgrutil.h` (`NetpNetBiosReset`,
//!   `NetpNetBiosGetAdapterNumbers`, `NetpNetBiosAddName`, `NetpNetBiosDelName`,
//!   `NetpNetBiosCall`, `NetpNetBiosHangup`, `NetpNetBiosSend`,
//!   `NetpNetBiosReceive`)
//! - Wine 12.0-rc2 `include/nb30.h`, `dlls/netapi32/netapi32.spec`, and
//!   `NetpNetBiosStatusToApiStatus`
//!
//! Scope and limits:
//! - Strictly in-process guest loopback on LANA `0` (zero host sockets, zero
//!   SMB/NetBT I/O, zero host adapter reads). Unsupported LANA numbers fail
//!   with `NRC_BRIDGE` (`0x23`) / `NERR_NetworkError` (`2136`).
//! - Sessions are real paired endpoints only: a caller (`NetpNetBiosCall` or
//!   synchronous `Netbios(NCBCALL)`) must pair with an active synchronous
//!   `Netbios(NCBLISTEN)` on the same LANA. Pairing allocates two distinct LSNs
//!   with cross-wired message queues so sends on one endpoint are received only
//!   by its peer (never echoed to the sender's own LSN).
//! - Asynchronous NCBs (`ASYNCH` / `0x80`, `ncb_post` callbacks) and datagram
//!   commands are not supported and fail honestly with `NRC_ILLCMD` (`0x03`).
//! - Blocking `NCBLISTEN`, `NCBCALL` / `NetpNetBiosCall`, and `NCBRECV` /
//!   `NetpNetBiosReceive` waits are always bounded in duration and wake
//!   immediately on cross-thread pairing, send, hangup, or adapter reset.

use super::{Ncb, NetpNetBiosStatusToApiStatus, NERR_SUCCESS};
use crate::handles::with_event;
use crate::misc::mswsock::storage::{readable, writable};
use crate::types::err::{ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::types::{DWORD, HANDLE, LPCWSTR};
use std::collections::{BTreeMap, VecDeque};
use std::mem::{offset_of, size_of};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const NCBNAMSZ: usize = 16;
const MAX_LANA: usize = 0xfe;
const DEFAULT_LANA: u8 = 0;
const MIN_NAME_NUM: u8 = 2;
const MAX_NAME_NUM: u8 = 254;
const MIN_LSN: u8 = 1;
const MAX_LSN: u8 = 254;
const MAX_QUEUED_MESSAGES: usize = 256;
const MAX_QUEUE_BYTES_PER_SESSION: usize = 1024 * 1024;
const NB_TIMEOUT_TICK: Duration = Duration::from_millis(500);
const DEFAULT_RECV_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_RECV_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_LISTEN_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LISTEN_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_millis(150);
const MAX_CALL_TIMEOUT: Duration = Duration::from_secs(2);

// Standard NetBIOS 3.0 command codes (nb30.h).
const NCBCALL: u8 = 0x10;
const NCBLISTEN: u8 = 0x11;
const NCBHANGUP: u8 = 0x12;
const NCBSEND: u8 = 0x14;
const NCBRECV: u8 = 0x15;
const NCBADDNAME: u8 = 0x30;
const NCBDELNAME: u8 = 0x31;
const NCBRESET: u8 = 0x32;
const NCBASTAT: u8 = 0x33;
const NCBSSTAT: u8 = 0x34;
const NCBENUM: u8 = 0x37;
const NCBSENDNA: u8 = 0x71;
const ASYNCH: u8 = 0x80;

// Session & name status flags (nb30.h).
const LISTEN_OUTSTANDING: u8 = 0x01;
const SESSION_ESTABLISHED: u8 = 0x03;
const HANGUP_COMPLETE: u8 = 0x05;
const REGISTERED: u8 = 0x04;
const DEREGISTERED: u8 = 0x05;

// Standard NetBIOS 3.0 return codes (nb30.h).
const NRC_GOODRET: u8 = 0x00;
const NRC_BUFLEN: u8 = 0x01;
const NRC_ILLCMD: u8 = 0x03;
const NRC_CMDTMO: u8 = 0x05;
const NRC_INCOMP: u8 = 0x06;
const NRC_BADDR: u8 = 0x07;
const NRC_SNUMOUT: u8 = 0x08;
const NRC_NORES: u8 = 0x09;
const NRC_SCLOSED: u8 = 0x0a;
const NRC_CMDCAN: u8 = 0x0b;
const NRC_DUPNAME: u8 = 0x0d;
const NRC_NAMTFUL: u8 = 0x0e;
const NRC_ACTSES: u8 = 0x0f;
const NRC_LOCTFUL: u8 = 0x11;
const NRC_NOCALL: u8 = 0x14;
const NRC_NOWILD: u8 = 0x15;
const NRC_NAMERR: u8 = 0x17;
const NRC_BRIDGE: u8 = 0x23;
const NRC_ENVNOTDEF: u8 = 0x34;
const NRC_INVADDRESS: u8 = 0x39;
const NRC_PENDING: u8 = 0xff;

/// Exact Win64 `LANA_ENUM` layout (`nb30.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LanaEnum {
    pub length: u8,
    pub lana: [u8; MAX_LANA + 1],
}

/// Exact Win64 `ADAPTER_STATUS` layout (`nb30.h`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct AdapterStatus {
    adapter_address: [u8; 6],
    rev_major: u8,
    reserved0: u8,
    adapter_type: u8,
    rev_minor: u8,
    duration: u16,
    frmr_recv: u16,
    frmr_xmit: u16,
    iframe_recv_error: u16,
    xmit_aborts: u16,
    xmit_success: u32,
    recv_success: u32,
    iframe_xmit_error: u16,
    recv_buffer_unavail: u16,
    t1_timeouts: u16,
    ti_timeouts: u16,
    reserved1: u32,
    free_ncbs: u16,
    max_cfg_ncbs: u16,
    max_ncbs: u16,
    xmit_buf_unavail: u16,
    max_dgram_size: u16,
    pending_sess: u16,
    max_cfg_sess: u16,
    max_sess: u16,
    max_sess_pkt_size: u16,
    name_count: u16,
}

/// Exact Win64 `NAME_BUFFER` layout (`nb30.h`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct NameBuffer {
    name: [u8; NCBNAMSZ],
    name_num: u8,
    name_flags: u8,
}

/// Exact Win64 `SESSION_HEADER` layout (`nb30.h`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct SessionHeader {
    sess_name: u8,
    num_sess: u8,
    rcv_dg_outstanding: u8,
    rcv_any_outstanding: u8,
}

/// Exact Win64 `SESSION_BUFFER` layout (`nb30.h`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct SessionBuffer {
    lsn: u8,
    state: u8,
    local_name: [u8; NCBNAMSZ],
    remote_name: [u8; NCBNAMSZ],
    rcvs_outstanding: u8,
    sends_outstanding: u8,
}

const _: () = {
    assert!(size_of::<LanaEnum>() == 256);
    assert!(offset_of!(LanaEnum, length) == 0);
    assert!(offset_of!(LanaEnum, lana) == 1);
    assert!(size_of::<AdapterStatus>() == 60);
    assert!(offset_of!(AdapterStatus, xmit_success) == 20);
    assert!(offset_of!(AdapterStatus, reserved1) == 36);
    assert!(offset_of!(AdapterStatus, name_count) == 58);
    assert!(size_of::<NameBuffer>() == 18);
    assert!(size_of::<SessionHeader>() == 4);
    assert!(size_of::<SessionBuffer>() == 36);
};

#[derive(Clone, Copy)]
struct NameEntry {
    name: [u8; NCBNAMSZ],
    deregistered: bool,
}

#[derive(Clone, Copy)]
enum ListenOutcome {
    Waiting,
    Matched {
        lsn: u8,
        caller_name: [u8; NCBNAMSZ],
    },
}

struct PendingListen {
    local_name: [u8; NCBNAMSZ],
    callname_filter: Option<[u8; NCBNAMSZ]>,
    rto_ticks: u8,
    outcome: ListenOutcome,
}

impl PendingListen {
    fn accepts_caller(&self, caller_name: &[u8; NCBNAMSZ]) -> bool {
        match self.callname_filter {
            None => true,
            Some(expected) => expected == *caller_name,
        }
    }
}

struct SessionState {
    id: u64,
    peer_lsn: u8,
    peer_id: u64,
    local_name: [u8; NCBNAMSZ],
    remote_name: [u8; NCBNAMSZ],
    rto_ticks: u8,
    peer_closed: bool,
    queue: VecDeque<Vec<u8>>,
    queued_bytes: usize,
}

struct AdapterState {
    reset: bool,
    reset_epoch: u64,
    next_session_id: u64,
    next_listen_id: u64,
    names: BTreeMap<u8, NameEntry>,
    sessions: BTreeMap<u8, SessionState>,
    listeners: BTreeMap<u64, PendingListen>,
}

impl AdapterState {
    fn new() -> Self {
        Self {
            reset: false,
            reset_epoch: 0,
            next_session_id: 1,
            next_listen_id: 1,
            names: BTreeMap::new(),
            sessions: BTreeMap::new(),
            listeners: BTreeMap::new(),
        }
    }

    fn reset_adapter(&mut self, enable: bool) {
        self.reset = enable;
        self.reset_epoch = self.reset_epoch.wrapping_add(1);
        self.names.clear();
        self.sessions.clear();
        self.listeners.clear();
    }

    fn alloc_name_num(&self) -> Option<u8> {
        (MIN_NAME_NUM..=MAX_NAME_NUM).find(|num| !self.names.contains_key(num))
    }

    fn alloc_lsn_pair(&self) -> Option<(u8, u8)> {
        let mut free = (MIN_LSN..=MAX_LSN).filter(|lsn| !self.sessions.contains_key(lsn));
        let first = free.next()?;
        let second = free.next()?;
        Some((first, second))
    }

    fn alloc_session_id(&mut self) -> u64 {
        let id = self.next_session_id;
        self.next_session_id = id.wrapping_add(1).max(1);
        id
    }

    fn alloc_listen_id(&mut self) -> u64 {
        let id = self.next_listen_id;
        self.next_listen_id = id.wrapping_add(1).max(1);
        id
    }

    fn is_name_active(&self, name: &[u8; NCBNAMSZ]) -> bool {
        self.names
            .values()
            .any(|entry| !entry.deregistered && entry.name == *name)
    }

    fn name_num_of(&self, name: &[u8; NCBNAMSZ]) -> Option<u8> {
        self.names
            .iter()
            .find_map(|(&num, entry)| (entry.name == *name).then_some(num))
    }

    fn has_active_usage_for_name(&self, name: &[u8; NCBNAMSZ]) -> bool {
        self.sessions.values().any(|s| &s.local_name == name)
            || self
                .listeners
                .values()
                .any(|l| matches!(l.outcome, ListenOutcome::Waiting) && &l.local_name == name)
    }

    fn purge_deregistered_names(&mut self) {
        let to_remove: Vec<u8> = self
            .names
            .iter()
            .filter_map(|(&num, entry)| {
                if entry.deregistered && !self.has_active_usage_for_name(&entry.name) {
                    Some(num)
                } else {
                    None
                }
            })
            .collect();
        for num in to_remove {
            self.names.remove(&num);
        }
    }
}

struct TransportState {
    adapters: BTreeMap<u8, AdapterState>,
}

impl TransportState {
    fn new() -> Self {
        let mut adapters = BTreeMap::new();
        adapters.insert(DEFAULT_LANA, AdapterState::new());
        Self { adapters }
    }

    fn adapter_mut(&mut self, lana: u8) -> Result<&mut AdapterState, u8> {
        let adapter = self.adapters.get_mut(&lana).ok_or(NRC_BRIDGE)?;
        if !adapter.reset {
            return Err(NRC_ENVNOTDEF);
        }
        Ok(adapter)
    }
}

struct NetBiosTransport {
    state: Mutex<TransportState>,
    cvar: Condvar,
}

fn transport() -> &'static NetBiosTransport {
    static TRANSPORT: OnceLock<NetBiosTransport> = OnceLock::new();
    TRANSPORT.get_or_init(|| NetBiosTransport {
        state: Mutex::new(TransportState::new()),
        cvar: Condvar::new(),
    })
}

#[inline]
unsafe fn nrc_to_api(nrc: u8) -> DWORD {
    NetpNetBiosStatusToApiStatus(nrc as DWORD)
}

#[inline]
fn ticks_to_timeout(ticks: u8, default: Duration, max: Duration) -> Duration {
    if ticks == 0 {
        default
    } else {
        NB_TIMEOUT_TICK
            .saturating_mul(u32::from(ticks))
            .min(max)
    }
}

fn validate_ncb_name(name: &[u8; NCBNAMSZ], allow_wildcard: bool) -> Result<(), u8> {
    if name[0] == b'*' {
        return if allow_wildcard {
            Ok(())
        } else {
            Err(NRC_NOWILD)
        };
    }
    if name[0] == 0 {
        return Err(NRC_NOWILD);
    }
    if name[..NCBNAMSZ - 1].iter().all(|&b| b == b' ' || b == 0) {
        return Err(NRC_NAMERR);
    }
    Ok(())
}

/// Reads an OEM/ANSI NetBIOS name (`LPSTR`) safely from guest memory.
///
/// Accepts either a 16-byte fixed NetBIOS name (as produced by
/// `NetpStringToNetBiosName`, with suffix in byte 15) or a shorter
/// NUL-terminated ASCII/OEM string (space-padded to 15 bytes with `0x00`
/// suffix, without reading past the NUL byte).
unsafe fn read_oem_netbios_name(ptr: *const u8) -> Result<[u8; NCBNAMSZ], DWORD> {
    if ptr.is_null() || readable(ptr, 1).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let first = ptr.read_unaligned();
    if first == 0 || first == b'*' {
        return Err(nrc_to_api(NRC_NOWILD));
    }
    let mut out = [b' '; NCBNAMSZ];
    out[0] = first;
    let mut saw_nul = false;
    for i in 1..(NCBNAMSZ - 1) {
        if readable(ptr.add(i), 1).is_err() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let b = ptr.add(i).read_unaligned();
        if b == 0 {
            saw_nul = true;
            out[NCBNAMSZ - 1] = 0x00;
            break;
        }
        out[i] = b;
    }
    if !saw_nul {
        if readable(ptr.add(NCBNAMSZ - 1), 1).is_err() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        out[NCBNAMSZ - 1] = ptr.add(NCBNAMSZ - 1).read_unaligned();
    }
    if out[..NCBNAMSZ - 1].iter().all(|&b| b == b' ') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(out)
}

struct WideTarget {
    base: [u8; NCBNAMSZ - 1],
    explicit_suffix: Option<u8>,
}

/// Reads a UTF-16 `LPTSTR` (`NameToCall` / `Sender`) safely from possibly
/// unaligned guest memory and normalizes its 15-byte NetBIOS base name.
unsafe fn parse_wide_netbios_target(ptr: LPCWSTR) -> Result<WideTarget, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut units = [0u16; NCBNAMSZ + 1];
    let mut len = 0usize;
    while len <= NCBNAMSZ {
        let byte_ptr = ptr.cast::<u8>().add(len * 2);
        if readable(byte_ptr, 2).is_err() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let u = byte_ptr.cast::<u16>().read_unaligned();
        if u == 0 {
            break;
        }
        units[len] = u;
        len += 1;
    }
    if len == 0 || len > NCBNAMSZ {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if units[0] == u16::from(b'*') {
        return Err(nrc_to_api(NRC_NOWILD));
    }
    let base_len = len.min(NCBNAMSZ - 1);
    let mut base = [b' '; NCBNAMSZ - 1];
    for i in 0..base_len {
        let u = units[i];
        if !(0x20..=0x7F).contains(&u) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        base[i] = (u as u8).to_ascii_uppercase();
    }
    if base.iter().all(|&b| b == b' ') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let explicit_suffix = if len == NCBNAMSZ {
        if units[NCBNAMSZ - 1] > 0xFF {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Some(units[NCBNAMSZ - 1] as u8)
    } else {
        None
    };
    Ok(WideTarget {
        base,
        explicit_suffix,
    })
}

fn name_matches_wide_target(name: &[u8; NCBNAMSZ], target: &WideTarget) -> bool {
    if let Some(suffix) = target.explicit_suffix {
        name[NCBNAMSZ - 1] == suffix && name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
    } else {
        name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
    }
}

fn resolve_active_name(adapter: &AdapterState, target: &WideTarget) -> Option<[u8; NCBNAMSZ]> {
    if let Some(suffix) = target.explicit_suffix {
        return adapter.names.values().find_map(|entry| {
            if !entry.deregistered
                && entry.name[NCBNAMSZ - 1] == suffix
                && entry.name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
            {
                Some(entry.name)
            } else {
                None
            }
        });
    }
    // Prefer standard NetBIOS service suffixes in Messenger (0x03),
    // Workstation (0x00), Server (0x20) order, then any active matching base.
    for pref in [0x03u8, 0x00u8, 0x20u8] {
        if let Some(found) = adapter.names.values().find_map(|entry| {
            if !entry.deregistered
                && entry.name[NCBNAMSZ - 1] == pref
                && entry.name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
            {
                Some(entry.name)
            } else {
                None
            }
        }) {
            return Some(found);
        }
    }
    adapter.names.values().find_map(|entry| {
        if !entry.deregistered && entry.name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base) {
            Some(entry.name)
        } else {
            None
        }
    })
}

fn has_any_active_matching_name(adapter: &AdapterState, target: &WideTarget) -> bool {
    adapter
        .names
        .values()
        .any(|entry| !entry.deregistered && name_matches_wide_target(&entry.name, target))
}

enum CallerSpec<'a> {
    Exact([u8; NCBNAMSZ]),
    Wide(&'a WideTarget),
}

enum RemoteSpec<'a> {
    Exact([u8; NCBNAMSZ]),
    Wide(&'a WideTarget),
}

fn find_matching_listener_id(
    adapter: &AdapterState,
    caller_name: &[u8; NCBNAMSZ],
    remote: &RemoteSpec<'_>,
) -> Option<u64> {
    match remote {
        RemoteSpec::Exact(target_name) => adapter.listeners.iter().find_map(|(&id, l)| {
            if matches!(l.outcome, ListenOutcome::Waiting)
                && l.local_name == *target_name
                && adapter.is_name_active(&l.local_name)
                && l.accepts_caller(caller_name)
            {
                Some(id)
            } else {
                None
            }
        }),
        RemoteSpec::Wide(target) => {
            if let Some(suffix) = target.explicit_suffix {
                return adapter.listeners.iter().find_map(|(&id, l)| {
                    if matches!(l.outcome, ListenOutcome::Waiting)
                        && l.local_name[NCBNAMSZ - 1] == suffix
                        && l.local_name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
                        && adapter.is_name_active(&l.local_name)
                        && l.accepts_caller(caller_name)
                    {
                        Some(id)
                    } else {
                        None
                    }
                });
            }
            for pref in [0x03u8, 0x00u8, 0x20u8] {
                if let Some(id) = adapter.listeners.iter().find_map(|(&id, l)| {
                    if matches!(l.outcome, ListenOutcome::Waiting)
                        && l.local_name[NCBNAMSZ - 1] == pref
                        && l.local_name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
                        && adapter.is_name_active(&l.local_name)
                        && l.accepts_caller(caller_name)
                    {
                        Some(id)
                    } else {
                        None
                    }
                }) {
                    return Some(id);
                }
            }
            adapter.listeners.iter().find_map(|(&id, l)| {
                if matches!(l.outcome, ListenOutcome::Waiting)
                    && l.local_name[..NCBNAMSZ - 1].eq_ignore_ascii_case(&target.base)
                    && adapter.is_name_active(&l.local_name)
                    && l.accepts_caller(caller_name)
                {
                    Some(id)
                } else {
                    None
                }
            })
        }
    }
}

fn pop_session_chunk(session: &mut SessionState, max_len: usize) -> Option<(Vec<u8>, bool)> {
    let front = session.queue.front_mut()?;
    if front.len() <= max_len {
        let msg = session.queue.pop_front().unwrap();
        session.queued_bytes = session.queued_bytes.saturating_sub(msg.len());
        Some((msg, false))
    } else {
        let tail = front.split_off(max_len);
        let head = std::mem::replace(front, tail);
        session.queued_bytes = session.queued_bytes.saturating_sub(head.len());
        Some((head, true))
    }
}

// ---------------------------------------------------------------------------
// Shared in-process guest NetBIOS transport core
// ---------------------------------------------------------------------------

fn snapshot_lana_enum() -> LanaEnum {
    let state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = LanaEnum {
        length: 0,
        lana: [0u8; MAX_LANA + 1],
    };
    for &lana in state.adapters.keys() {
        let idx = out.length as usize;
        if idx >= out.lana.len() {
            break;
        }
        out.lana[idx] = lana;
        out.length += 1;
    }
    out
}

fn reset_adapter_core(lana: u8, enable: bool) -> u8 {
    let t = transport();
    let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(adapter) = state.adapters.get_mut(&lana) else {
        return NRC_BRIDGE;
    };
    adapter.reset_adapter(enable);
    t.cvar.notify_all();
    NRC_GOODRET
}

fn add_name_core(lana: u8, name: [u8; NCBNAMSZ]) -> Result<u8, u8> {
    let mut state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
    let adapter = state.adapter_mut(lana)?;
    if adapter.names.values().any(|entry| entry.name == name) {
        return Err(NRC_DUPNAME);
    }
    let num = adapter.alloc_name_num().ok_or(NRC_NAMTFUL)?;
    adapter.names.insert(
        num,
        NameEntry {
            name,
            deregistered: false,
        },
    );
    Ok(num)
}

fn del_name_core(lana: u8, name: [u8; NCBNAMSZ]) -> u8 {
    let mut state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
    let adapter = match state.adapter_mut(lana) {
        Ok(a) => a,
        Err(nrc) => return nrc,
    };
    let Some(num) = adapter.name_num_of(&name) else {
        return NRC_NAMERR;
    };
    if adapter.has_active_usage_for_name(&name) {
        if let Some(entry) = adapter.names.get_mut(&num) {
            entry.deregistered = true;
        }
        return NRC_ACTSES;
    }
    adapter.names.remove(&num);
    NRC_GOODRET
}

fn listen_for_call_core(
    lana: u8,
    local_name: [u8; NCBNAMSZ],
    callname_filter: Option<[u8; NCBNAMSZ]>,
    rto_ticks: u8,
) -> Result<(u8, [u8; NCBNAMSZ]), u8> {
    let t = transport();
    let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
    let (expected_epoch, listen_id) = {
        let adapter = state.adapter_mut(lana)?;
        if !adapter.is_name_active(&local_name) {
            return Err(NRC_NAMERR);
        }
        if adapter.sessions.len() >= MAX_LSN as usize {
            return Err(NRC_LOCTFUL);
        }
        let listen_id = adapter.alloc_listen_id();
        adapter.listeners.insert(
            listen_id,
            PendingListen {
                local_name,
                callname_filter,
                rto_ticks,
                outcome: ListenOutcome::Waiting,
            },
        );
        let epoch = adapter.reset_epoch;
        t.cvar.notify_all();
        (epoch, listen_id)
    };

    let deadline = Instant::now()
        + ticks_to_timeout(rto_ticks, DEFAULT_LISTEN_TIMEOUT, MAX_LISTEN_TIMEOUT);
    loop {
        let Some(adapter) = state.adapters.get_mut(&lana) else {
            return Err(NRC_CMDCAN);
        };
        if !adapter.reset || adapter.reset_epoch != expected_epoch {
            return Err(NRC_CMDCAN);
        }
        match adapter.listeners.get(&listen_id).map(|l| l.outcome) {
            Some(ListenOutcome::Matched { lsn, caller_name }) => {
                adapter.listeners.remove(&listen_id);
                return Ok((lsn, caller_name));
            }
            None => return Err(NRC_CMDCAN),
            Some(ListenOutcome::Waiting) => {}
        }
        let now = Instant::now();
        if now >= deadline {
            adapter.listeners.remove(&listen_id);
            adapter.purge_deregistered_names();
            return Err(NRC_CMDTMO);
        }
        let (guard, _) = t
            .cvar
            .wait_timeout(state, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
    }
}

fn connect_to_listener_core(
    lana: u8,
    caller: CallerSpec<'_>,
    remote: RemoteSpec<'_>,
    rto_ticks: u8,
    sto_ticks: u8,
) -> Result<u8, u8> {
    let t = transport();
    let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
    let (expected_epoch, caller_name) = {
        let adapter = state.adapter_mut(lana)?;
        let resolved_caller = match caller {
            CallerSpec::Exact(name) => {
                if !adapter.is_name_active(&name) {
                    return Err(NRC_NAMERR);
                }
                name
            }
            CallerSpec::Wide(target) => resolve_active_name(adapter, target).ok_or(NRC_NAMERR)?,
        };
        let remote_exists = match remote {
            RemoteSpec::Exact(name) => adapter.is_name_active(&name),
            RemoteSpec::Wide(target) => has_any_active_matching_name(adapter, target),
        };
        if !remote_exists {
            return Err(NRC_NOCALL);
        }
        (adapter.reset_epoch, resolved_caller)
    };

    let deadline =
        Instant::now() + ticks_to_timeout(sto_ticks, DEFAULT_CALL_TIMEOUT, MAX_CALL_TIMEOUT);
    loop {
        let Some(adapter) = state.adapters.get_mut(&lana) else {
            return Err(NRC_CMDCAN);
        };
        if !adapter.reset || adapter.reset_epoch != expected_epoch {
            return Err(NRC_CMDCAN);
        }
        if !adapter.is_name_active(&caller_name) {
            return Err(NRC_NAMERR);
        }
        let remote_exists = match remote {
            RemoteSpec::Exact(name) => adapter.is_name_active(&name),
            RemoteSpec::Wide(target) => has_any_active_matching_name(adapter, target),
        };
        if !remote_exists {
            return Err(NRC_NOCALL);
        }

        if let Some(listen_id) = find_matching_listener_id(adapter, &caller_name, &remote) {
            let (caller_lsn, listener_lsn) = adapter.alloc_lsn_pair().ok_or(NRC_LOCTFUL)?;
            let caller_id = adapter.alloc_session_id();
            let listener_id = adapter.alloc_session_id();
            let (listener_name, listener_rto) = {
                let listener = adapter.listeners.get_mut(&listen_id).unwrap();
                listener.outcome = ListenOutcome::Matched {
                    lsn: listener_lsn,
                    caller_name,
                };
                (listener.local_name, listener.rto_ticks)
            };
            adapter.sessions.insert(
                caller_lsn,
                SessionState {
                    id: caller_id,
                    peer_lsn: listener_lsn,
                    peer_id: listener_id,
                    local_name: caller_name,
                    remote_name: listener_name,
                    rto_ticks,
                    peer_closed: false,
                    queue: VecDeque::new(),
                    queued_bytes: 0,
                },
            );
            adapter.sessions.insert(
                listener_lsn,
                SessionState {
                    id: listener_id,
                    peer_lsn: caller_lsn,
                    peer_id: caller_id,
                    local_name: listener_name,
                    remote_name: caller_name,
                    rto_ticks: listener_rto,
                    peer_closed: false,
                    queue: VecDeque::new(),
                    queued_bytes: 0,
                },
            );
            t.cvar.notify_all();
            return Ok(caller_lsn);
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(NRC_NOCALL);
        }
        let (guard, _) = t
            .cvar
            .wait_timeout(state, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
    }
}

fn hangup_session_core(lana: u8, lsn: u8) -> u8 {
    let t = transport();
    let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
    let adapter = match state.adapter_mut(lana) {
        Ok(a) => a,
        Err(nrc) => return nrc,
    };
    if lsn < MIN_LSN {
        return NRC_SNUMOUT;
    }
    let Some(removed) = adapter.sessions.remove(&lsn) else {
        return NRC_SNUMOUT;
    };
    if let Some(peer) = adapter.sessions.get_mut(&removed.peer_lsn) {
        if peer.id == removed.peer_id {
            peer.peer_closed = true;
        }
    }
    adapter.purge_deregistered_names();
    t.cvar.notify_all();
    NRC_GOODRET
}

fn send_payload_core(lana: u8, lsn: u8, payload: Vec<u8>) -> u8 {
    let t = transport();
    let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
    let adapter = match state.adapter_mut(lana) {
        Ok(a) => a,
        Err(nrc) => return nrc,
    };
    let (peer_lsn, peer_id, peer_closed) = {
        let Some(src) = adapter.sessions.get(&lsn) else {
            return NRC_SNUMOUT;
        };
        (src.peer_lsn, src.peer_id, src.peer_closed)
    };
    if peer_closed {
        return NRC_SCLOSED;
    }
    let Some(peer) = adapter.sessions.get_mut(&peer_lsn) else {
        return NRC_SCLOSED;
    };
    if peer.id != peer_id {
        return NRC_SCLOSED;
    }
    let len = payload.len();
    if peer.queue.len() >= MAX_QUEUED_MESSAGES
        || peer
            .queued_bytes
            .checked_add(len)
            .map_or(true, |total| total > MAX_QUEUE_BYTES_PER_SESSION)
    {
        return NRC_NORES;
    }
    peer.queued_bytes += len;
    peer.queue.push_back(payload);
    t.cvar.notify_all();
    NRC_GOODRET
}

enum RecvOutcome {
    Data { chunk: Vec<u8>, incomplete: bool },
    ClosedOrTimeout { nrc: u8, signal_event: bool },
}

fn recv_payload_core(
    lana: u8,
    lsn: u8,
    max_len: usize,
    event_handle: Option<HANDLE>,
) -> RecvOutcome {
    let t = transport();
    let (expected_epoch, expected_id, recv_timeout) = {
        let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
        let adapter = match state.adapter_mut(lana) {
            Ok(a) => a,
            Err(nrc) => {
                return RecvOutcome::ClosedOrTimeout {
                    nrc,
                    signal_event: false,
                };
            }
        };
        let reset_epoch = adapter.reset_epoch;
        let Some(session) = adapter.sessions.get_mut(&lsn) else {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SNUMOUT,
                signal_event: false,
            };
        };
        if let Some((chunk, incomplete)) = pop_session_chunk(session, max_len) {
            return RecvOutcome::Data { chunk, incomplete };
        }
        if session.peer_closed {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SCLOSED,
                signal_event: true,
            };
        }
        (
            reset_epoch,
            session.id,
            ticks_to_timeout(session.rto_ticks, DEFAULT_RECV_TIMEOUT, MAX_RECV_TIMEOUT),
        )
    };

    if let Some(ev) = event_handle {
        let _ = with_event(ev, |e| e.reset());
    }

    let deadline = Instant::now() + recv_timeout;
    let mut state = t.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let Some(adapter) = state.adapters.get_mut(&lana) else {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SCLOSED,
                signal_event: true,
            };
        };
        if !adapter.reset || adapter.reset_epoch != expected_epoch {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SCLOSED,
                signal_event: true,
            };
        }
        let Some(session) = adapter.sessions.get_mut(&lsn) else {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SCLOSED,
                signal_event: true,
            };
        };
        if session.id != expected_id {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SCLOSED,
                signal_event: true,
            };
        }
        if let Some((chunk, incomplete)) = pop_session_chunk(session, max_len) {
            return RecvOutcome::Data { chunk, incomplete };
        }
        if session.peer_closed {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_SCLOSED,
                signal_event: true,
            };
        }
        let now = Instant::now();
        if now >= deadline {
            return RecvOutcome::ClosedOrTimeout {
                nrc: NRC_CMDTMO,
                signal_event: true,
            };
        }
        let (guard, _) = t
            .cvar
            .wait_timeout(state, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
    }
}

// ---------------------------------------------------------------------------
// Synchronous Netbios(PNCB) entrypoint (wired by parent netapi32::Netbios)
// ---------------------------------------------------------------------------

#[inline]
unsafe fn write_ncb_u8(pncb: *mut u8, offset: usize, val: u8) {
    pncb.add(offset).write_unaligned(val);
}

#[inline]
unsafe fn write_ncb_u16(pncb: *mut u8, offset: usize, val: u16) {
    pncb.add(offset).cast::<u16>().write_unaligned(val);
}

#[inline]
unsafe fn write_ncb_status(pncb: *mut u8, rc: u8) -> u8 {
    write_ncb_u8(pncb, offset_of!(Ncb, ncb_retcode), rc);
    write_ncb_u8(pncb, offset_of!(Ncb, ncb_cmd_cplt), rc);
    rc
}

unsafe fn handle_ncb_enum(ncb: &Ncb) -> u8 {
    let size = ncb.ncb_length as usize;
    if ncb.ncb_buffer.is_null() || (size > 0 && writable(ncb.ncb_buffer, size).is_err()) {
        return NRC_BADDR;
    }
    if size < size_of::<LanaEnum>() {
        return NRC_BUFLEN;
    }
    let out = snapshot_lana_enum();
    std::ptr::copy_nonoverlapping(
        (&out as *const LanaEnum).cast::<u8>(),
        ncb.ncb_buffer,
        size_of::<LanaEnum>(),
    );
    NRC_GOODRET
}

unsafe fn handle_ncb_astat(pncb: *mut u8, ncb: &Ncb) -> u8 {
    let size = ncb.ncb_length as usize;
    if ncb.ncb_buffer.is_null() || (size > 0 && writable(ncb.ncb_buffer, size).is_err()) {
        return NRC_BADDR;
    }
    if size < size_of::<AdapterStatus>() {
        return NRC_BUFLEN;
    }
    let (mut status, name_entries) = {
        let mut state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
        let adapter = match state.adapter_mut(ncb.ncb_lana_num) {
            Ok(a) => a,
            Err(nrc) => return nrc,
        };
        if ncb.ncb_callname[0] != b'*' && !adapter.is_name_active(&ncb.ncb_callname) {
            return NRC_NOCALL;
        }
        let entries: Vec<NameBuffer> = adapter
            .names
            .iter()
            .map(|(&num, entry)| NameBuffer {
                name: entry.name,
                name_num: num,
                name_flags: if entry.deregistered {
                    DEREGISTERED
                } else {
                    REGISTERED
                },
            })
            .collect();
        let status = AdapterStatus {
            adapter_address: [0x02, 0x00, 0x00, 0x00, 0x00, ncb.ncb_lana_num],
            rev_major: 3,
            reserved0: 0,
            adapter_type: 0xfe,
            rev_minor: 0,
            duration: 0,
            frmr_recv: 0,
            frmr_xmit: 0,
            iframe_recv_error: 0,
            xmit_aborts: 0,
            xmit_success: 0,
            recv_success: 0,
            iframe_xmit_error: 0,
            recv_buffer_unavail: 0,
            t1_timeouts: 0,
            ti_timeouts: 0,
            reserved1: 0,
            free_ncbs: 254,
            max_cfg_ncbs: 254,
            max_ncbs: 254,
            xmit_buf_unavail: 0,
            max_dgram_size: 512,
            pending_sess: adapter.sessions.len().min(u16::MAX as usize) as u16,
            max_cfg_sess: MAX_LSN as u16,
            max_sess: MAX_LSN as u16,
            max_sess_pkt_size: u16::MAX,
            name_count: 0,
        };
        (status, entries)
    };

    let max_names = (size - size_of::<AdapterStatus>()) / size_of::<NameBuffer>();
    let copy_count = name_entries.len().min(max_names);
    status.name_count = copy_count as u16;
    std::ptr::copy_nonoverlapping(
        (&status as *const AdapterStatus).cast::<u8>(),
        ncb.ncb_buffer,
        size_of::<AdapterStatus>(),
    );
    let mut dst = ncb.ncb_buffer.add(size_of::<AdapterStatus>());
    for entry in name_entries.iter().take(copy_count) {
        std::ptr::copy_nonoverlapping(
            (entry as *const NameBuffer).cast::<u8>(),
            dst,
            size_of::<NameBuffer>(),
        );
        dst = dst.add(size_of::<NameBuffer>());
    }
    let written = size_of::<AdapterStatus>() + copy_count * size_of::<NameBuffer>();
    write_ncb_u16(pncb, offset_of!(Ncb, ncb_length), written as u16);
    if copy_count < name_entries.len() {
        NRC_INCOMP
    } else {
        NRC_GOODRET
    }
}

unsafe fn handle_ncb_sstat(pncb: *mut u8, ncb: &Ncb) -> u8 {
    let size = ncb.ncb_length as usize;
    if ncb.ncb_buffer.is_null() || (size > 0 && writable(ncb.ncb_buffer, size).is_err()) {
        return NRC_BADDR;
    }
    if size < size_of::<SessionHeader>() {
        return NRC_BUFLEN;
    }
    let wildcard = ncb.ncb_name[0] == b'*';
    let (sess_name, entries) = {
        let mut state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
        let adapter = match state.adapter_mut(ncb.ncb_lana_num) {
            Ok(a) => a,
            Err(nrc) => return nrc,
        };
        let sess_name = if wildcard {
            0
        } else {
            let Some(num) = adapter.name_num_of(&ncb.ncb_name) else {
                return NRC_NAMERR;
            };
            num
        };
        let mut entries = Vec::new();
        for (&lsn, s) in &adapter.sessions {
            if wildcard || s.local_name == ncb.ncb_name {
                entries.push(SessionBuffer {
                    lsn,
                    state: if s.peer_closed {
                        HANGUP_COMPLETE
                    } else {
                        SESSION_ESTABLISHED
                    },
                    local_name: s.local_name,
                    remote_name: s.remote_name,
                    rcvs_outstanding: 0,
                    sends_outstanding: 0,
                });
            }
        }
        for l in adapter.listeners.values() {
            if matches!(l.outcome, ListenOutcome::Waiting)
                && (wildcard || l.local_name == ncb.ncb_name)
            {
                entries.push(SessionBuffer {
                    lsn: 0,
                    state: LISTEN_OUTSTANDING,
                    local_name: l.local_name,
                    remote_name: l.callname_filter.unwrap_or(*b"*               "),
                    rcvs_outstanding: 0,
                    sends_outstanding: 0,
                });
            }
        }
        (sess_name, entries)
    };

    let max_entries = (size - size_of::<SessionHeader>()) / size_of::<SessionBuffer>();
    let overflow = entries.len() > max_entries;
    let copy_count = entries.len().min(max_entries).min(u8::MAX as usize);
    let header = SessionHeader {
        sess_name,
        num_sess: copy_count as u8,
        rcv_dg_outstanding: 0,
        rcv_any_outstanding: 0,
    };
    std::ptr::copy_nonoverlapping(
        (&header as *const SessionHeader).cast::<u8>(),
        ncb.ncb_buffer,
        size_of::<SessionHeader>(),
    );
    let mut dst = ncb.ncb_buffer.add(size_of::<SessionHeader>());
    for entry in entries.iter().take(copy_count) {
        std::ptr::copy_nonoverlapping(
            (entry as *const SessionBuffer).cast::<u8>(),
            dst,
            size_of::<SessionBuffer>(),
        );
        dst = dst.add(size_of::<SessionBuffer>());
    }
    let written = size_of::<SessionHeader>() + copy_count * size_of::<SessionBuffer>();
    write_ncb_u16(pncb, offset_of!(Ncb, ncb_length), written as u16);
    if overflow {
        NRC_BUFLEN
    } else {
        NRC_GOODRET
    }
}

/// Synchronous guest-local `Netbios(PNCB)` implementation sharing transport
/// state with `NetpNetBios*`. Wired into `netapi32::Netbios` by the parent.
pub(super) unsafe fn netbios(pncb: *mut u8) -> u8 {
    if pncb.is_null() || writable(pncb, size_of::<Ncb>()).is_err() {
        return NRC_INVADDRESS;
    }
    let ncb = pncb.cast::<Ncb>().read_unaligned();
    if (ncb.ncb_command & ASYNCH) != 0 {
        return write_ncb_status(pncb, NRC_ILLCMD);
    }
    if ncb.ncb_command == NCBENUM {
        let rc = handle_ncb_enum(&ncb);
        return write_ncb_status(pncb, rc);
    }

    // Unsupported LANA numbers fail with NRC_BRIDGE regardless of command.
    {
        let state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.adapters.contains_key(&ncb.ncb_lana_num) {
            return write_ncb_status(pncb, NRC_BRIDGE);
        }
    }

    let rc = match ncb.ncb_command {
        NCBRESET => reset_adapter_core(ncb.ncb_lana_num, ncb.ncb_lsn == 0),
        NCBADDNAME => match validate_ncb_name(&ncb.ncb_name, false) {
            Err(nrc) => nrc,
            Ok(()) => match add_name_core(ncb.ncb_lana_num, ncb.ncb_name) {
                Ok(num) => {
                    write_ncb_u8(pncb, offset_of!(Ncb, ncb_num), num);
                    NRC_GOODRET
                }
                Err(nrc) => nrc,
            },
        },
        NCBDELNAME => match validate_ncb_name(&ncb.ncb_name, false) {
            Err(nrc) => nrc,
            Ok(()) => del_name_core(ncb.ncb_lana_num, ncb.ncb_name),
        },
        NCBLISTEN => {
            if let Err(nrc) = validate_ncb_name(&ncb.ncb_name, false) {
                nrc
            } else if let Err(nrc) = validate_ncb_name(&ncb.ncb_callname, true) {
                nrc
            } else {
                let filter = if ncb.ncb_callname[0] == b'*' {
                    None
                } else {
                    Some(ncb.ncb_callname)
                };
                write_ncb_status(pncb, NRC_PENDING);
                match listen_for_call_core(ncb.ncb_lana_num, ncb.ncb_name, filter, ncb.ncb_rto) {
                    Ok((lsn, caller_name)) => {
                        write_ncb_u8(pncb, offset_of!(Ncb, ncb_lsn), lsn);
                        std::ptr::copy_nonoverlapping(
                            caller_name.as_ptr(),
                            pncb.add(offset_of!(Ncb, ncb_callname)),
                            NCBNAMSZ,
                        );
                        NRC_GOODRET
                    }
                    Err(nrc) => nrc,
                }
            }
        }
        NCBCALL => {
            if let Err(nrc) = validate_ncb_name(&ncb.ncb_name, false) {
                nrc
            } else if let Err(nrc) = validate_ncb_name(&ncb.ncb_callname, false) {
                nrc
            } else {
                write_ncb_status(pncb, NRC_PENDING);
                match connect_to_listener_core(
                    ncb.ncb_lana_num,
                    CallerSpec::Exact(ncb.ncb_name),
                    RemoteSpec::Exact(ncb.ncb_callname),
                    ncb.ncb_rto,
                    ncb.ncb_sto,
                ) {
                    Ok(lsn) => {
                        write_ncb_u8(pncb, offset_of!(Ncb, ncb_lsn), lsn);
                        NRC_GOODRET
                    }
                    Err(nrc) => nrc,
                }
            }
        }
        NCBHANGUP => hangup_session_core(ncb.ncb_lana_num, ncb.ncb_lsn),
        NCBSEND | NCBSENDNA => {
            let len = ncb.ncb_length as usize;
            if ncb.ncb_buffer.is_null()
                || (len > 0 && readable(ncb.ncb_buffer, ncb.ncb_length as u32).is_err())
            {
                NRC_BADDR
            } else {
                let mut payload = Vec::new();
                if len > 0 {
                    if payload.try_reserve_exact(len).is_err() {
                        return write_ncb_status(pncb, NRC_NORES);
                    }
                    payload.resize(len, 0);
                    std::ptr::copy_nonoverlapping(ncb.ncb_buffer, payload.as_mut_ptr(), len);
                }
                send_payload_core(ncb.ncb_lana_num, ncb.ncb_lsn, payload)
            }
        }
        NCBRECV => {
            let max_len = ncb.ncb_length as usize;
            if ncb.ncb_buffer.is_null()
                || (max_len > 0 && writable(ncb.ncb_buffer, max_len).is_err())
            {
                NRC_BADDR
            } else {
                write_ncb_status(pncb, NRC_PENDING);
                match recv_payload_core(ncb.ncb_lana_num, ncb.ncb_lsn, max_len, None) {
                    RecvOutcome::Data { chunk, incomplete } => {
                        if !chunk.is_empty() {
                            std::ptr::copy_nonoverlapping(
                                chunk.as_ptr(),
                                ncb.ncb_buffer,
                                chunk.len(),
                            );
                        }
                        write_ncb_u16(pncb, offset_of!(Ncb, ncb_length), chunk.len() as u16);
                        if incomplete {
                            NRC_INCOMP
                        } else {
                            NRC_GOODRET
                        }
                    }
                    RecvOutcome::ClosedOrTimeout { nrc, .. } => {
                        write_ncb_u16(pncb, offset_of!(Ncb, ncb_length), 0);
                        nrc
                    }
                }
            }
        }
        NCBASTAT => handle_ncb_astat(pncb, &ncb),
        NCBSSTAT => handle_ncb_sstat(pncb, &ncb),
        _ => NRC_ILLCMD,
    };

    write_ncb_status(pncb, rc)
}

// ---------------------------------------------------------------------------
// Exported netapi32!NetpNetBios* helpers (OpenNT msgrutil.h ABI)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpNetBiosReset(lan_adapter_number: u8) -> DWORD {
    nrc_to_api(reset_adapter_core(lan_adapter_number, true))
}

pub unsafe extern "win64" fn NetpNetBiosGetAdapterNumbers(
    lan_adapter_buffer: *mut u8,
    lan_adapter_buffer_size: u16,
) -> DWORD {
    if lan_adapter_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let size = lan_adapter_buffer_size as usize;
    if writable(lan_adapter_buffer, size).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if size < size_of::<LanaEnum>() {
        return nrc_to_api(NRC_BUFLEN);
    }
    let out = snapshot_lana_enum();
    std::ptr::copy_nonoverlapping(
        (&out as *const LanaEnum).cast::<u8>(),
        lan_adapter_buffer,
        size_of::<LanaEnum>(),
    );
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetpNetBiosAddName(
    netbios_name: *const u8,
    lan_adapter_number: u8,
    netbios_name_number: *mut u8,
) -> DWORD {
    if !netbios_name_number.is_null() && writable(netbios_name_number, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = match read_oem_netbios_name(netbios_name) {
        Ok(n) => n,
        Err(status) => return status,
    };
    match add_name_core(lan_adapter_number, name) {
        Ok(num) => {
            if !netbios_name_number.is_null() {
                netbios_name_number.write_unaligned(num);
            }
            NERR_SUCCESS
        }
        Err(nrc) => nrc_to_api(nrc),
    }
}

pub unsafe extern "win64" fn NetpNetBiosDelName(
    netbios_name: *const u8,
    lan_adapter_number: u8,
) -> DWORD {
    let name = match read_oem_netbios_name(netbios_name) {
        Ok(n) => n,
        Err(status) => return status,
    };
    nrc_to_api(del_name_core(lan_adapter_number, name))
}

pub unsafe extern "win64" fn NetpNetBiosCall(
    lan_adapter_number: u8,
    name_to_call: LPCWSTR,
    sender: LPCWSTR,
    session_number: *mut u8,
) -> DWORD {
    if writable(session_number, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    session_number.write_unaligned(0);
    let remote_target = match parse_wide_netbios_target(name_to_call) {
        Ok(t) => t,
        Err(status) => return status,
    };
    let local_target = match parse_wide_netbios_target(sender) {
        Ok(t) => t,
        Err(status) => return status,
    };
    match connect_to_listener_core(
        lan_adapter_number,
        CallerSpec::Wide(&local_target),
        RemoteSpec::Wide(&remote_target),
        0,
        0,
    ) {
        Ok(lsn) => {
            session_number.write_unaligned(lsn);
            NERR_SUCCESS
        }
        Err(nrc) => nrc_to_api(nrc),
    }
}

pub unsafe extern "win64" fn NetpNetBiosHangup(
    lan_adapter_number: u8,
    session_number: u8,
) -> DWORD {
    nrc_to_api(hangup_session_core(lan_adapter_number, session_number))
}

pub unsafe extern "win64" fn NetpNetBiosSend(
    lan_adapter_number: u8,
    session_number: u8,
    send_buffer: *const u8,
    send_buffer_size: u16,
) -> DWORD {
    if send_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let len = send_buffer_size as usize;
    if len > 0 && readable(send_buffer, send_buffer_size as u32).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut payload = Vec::new();
    if len > 0 {
        if payload.try_reserve_exact(len).is_err() {
            return nrc_to_api(NRC_NORES);
        }
        payload.resize(len, 0);
        std::ptr::copy_nonoverlapping(send_buffer, payload.as_mut_ptr(), len);
    }
    nrc_to_api(send_payload_core(lan_adapter_number, session_number, payload))
}

pub unsafe extern "win64" fn NetpNetBiosReceive(
    lan_adapter_number: u8,
    session_number: u8,
    receive_buffer: *mut u8,
    receive_buffer_size: u16,
    event_handle: HANDLE,
    number_of_bytes_received: *mut u16,
) -> DWORD {
    if writable(number_of_bytes_received, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    number_of_bytes_received.write_unaligned(0);
    if receive_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let max_len = receive_buffer_size as usize;
    if max_len > 0 && writable(receive_buffer, max_len).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let event = if event_handle.is_null() {
        None
    } else {
        if with_event(event_handle, |_| ()).is_none() {
            return ERROR_INVALID_HANDLE;
        }
        Some(event_handle)
    };

    match recv_payload_core(lan_adapter_number, session_number, max_len, event) {
        RecvOutcome::Data { chunk, incomplete } => {
            if !chunk.is_empty() {
                std::ptr::copy_nonoverlapping(chunk.as_ptr(), receive_buffer, chunk.len());
            }
            number_of_bytes_received.write_unaligned(chunk.len() as u16);
            if let Some(ev) = event {
                let _ = with_event(ev, |e| e.set());
            }
            if incomplete {
                nrc_to_api(NRC_INCOMP)
            } else {
                NERR_SUCCESS
            }
        }
        RecvOutcome::ClosedOrTimeout { nrc, signal_event } => {
            if signal_event {
                if let Some(ev) = event {
                    let _ = with_event(ev, |e| e.set());
                }
            }
            nrc_to_api(nrc)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::NERR_BASE;
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
    use crate::strings::to_wide_z;
    use crate::types::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
    use std::ptr::{null, null_mut};

    const NERR_NETWORK_ERROR: DWORD = NERR_BASE + 36; // 2136
    const NERR_NAME_NOT_FOUND: DWORD = NERR_BASE + 173; // 2273
    const NERR_ALREADY_EXISTS: DWORD = NERR_BASE + 176; // 2276
    const NERR_DELETE_LATER: DWORD = NERR_BASE + 198; // 2298
    const NAMETYPE_COMPUTER: DWORD = 4;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_uninitialized_for_test() {
        let mut state = transport().state.lock().unwrap_or_else(|e| e.into_inner());
        state.adapters.clear();
        state.adapters.insert(DEFAULT_LANA, AdapterState::new());
    }

    unsafe fn wait_for_listen_outstanding(lana: u8) -> bool {
        let mut buf = [0u8; size_of::<SessionHeader>() + 8 * size_of::<SessionBuffer>()];
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            let mut ncb = std::mem::zeroed::<Ncb>();
            ncb.ncb_command = NCBSSTAT;
            ncb.ncb_lana_num = lana;
            ncb.ncb_buffer = buf.as_mut_ptr();
            ncb.ncb_length = buf.len() as u16;
            ncb.ncb_name = *b"*               ";
            if netbios((&mut ncb as *mut Ncb).cast()) == NRC_GOODRET {
                let hdr = buf.as_ptr().cast::<SessionHeader>().read_unaligned();
                for i in 0..(hdr.num_sess as usize) {
                    let sb = buf
                        .as_ptr()
                        .add(size_of::<SessionHeader>() + i * size_of::<SessionBuffer>())
                        .cast::<SessionBuffer>()
                        .read_unaligned();
                    if sb.state == LISTEN_OUTSTANDING {
                        return true;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn adapter_enumeration_and_ncb_validation_handle_unaligned_and_errors() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NetpNetBiosGetAdapterNumbers(null_mut(), 256), ERROR_INVALID_PARAMETER);

            let mut small = [0x5au8; 255];
            assert_eq!(
                NetpNetBiosGetAdapterNumbers(small.as_mut_ptr(), small.len() as u16),
                NERR_NETWORK_ERROR
            );
            assert!(small.iter().all(|&b| b == 0x5a));

            let mut storage = [0xa5u8; size_of::<LanaEnum>() + 2];
            let unaligned = storage.as_mut_ptr().add(1);
            assert_eq!(
                NetpNetBiosGetAdapterNumbers(unaligned, size_of::<LanaEnum>() as u16),
                NERR_SUCCESS
            );
            assert_eq!(storage[0], 0xa5);
            assert_eq!(storage[size_of::<LanaEnum>() + 1], 0xa5);
            assert_eq!(storage[1], 1);
            assert_eq!(storage[2], DEFAULT_LANA);
            assert!(storage[3..=size_of::<LanaEnum>()].iter().all(|&b| b == 0));

            // Direct Netbios(PNCB) validation and NCBENUM on unaligned NCB.
            assert_eq!(netbios(null_mut()), NRC_INVADDRESS);

            let mut ncb_raw = [0xeeu8; size_of::<Ncb>() + 2];
            let ncb_ptr = ncb_raw.as_mut_ptr().add(1);
            let mut ncb = std::mem::zeroed::<Ncb>();
            ncb.ncb_command = NCBENUM;
            ncb.ncb_buffer = null_mut();
            ncb.ncb_length = size_of::<LanaEnum>() as u16;
            ncb_ptr.cast::<Ncb>().write_unaligned(ncb);
            assert_eq!(netbios(ncb_ptr), NRC_BADDR);

            ncb.ncb_buffer = small.as_mut_ptr();
            ncb.ncb_length = small.len() as u16;
            ncb_ptr.cast::<Ncb>().write_unaligned(ncb);
            assert_eq!(netbios(ncb_ptr), NRC_BUFLEN);

            storage.fill(0xa5);
            ncb.ncb_buffer = storage.as_mut_ptr().add(1);
            ncb.ncb_length = size_of::<LanaEnum>() as u16;
            ncb_ptr.cast::<Ncb>().write_unaligned(ncb);
            assert_eq!(netbios(ncb_ptr), NRC_GOODRET);
            let out_ncb = ncb_ptr.cast::<Ncb>().read_unaligned();
            assert_eq!((out_ncb.ncb_retcode, out_ncb.ncb_cmd_cplt), (NRC_GOODRET, NRC_GOODRET));
            assert_eq!((ncb_raw[0], ncb_raw[size_of::<Ncb>() + 1]), (0xee, 0xee));
            assert_eq!((storage[1], storage[2]), (1, DEFAULT_LANA));

            // Unsupported adapters fail NRC_BRIDGE; ASYNCH and unknown commands fail NRC_ILLCMD.
            let mut bad_lana = std::mem::zeroed::<Ncb>();
            bad_lana.ncb_command = NCBRESET;
            bad_lana.ncb_lana_num = 7;
            assert_eq!(netbios((&mut bad_lana as *mut Ncb).cast()), NRC_BRIDGE);
            assert_eq!((bad_lana.ncb_retcode, bad_lana.ncb_cmd_cplt), (NRC_BRIDGE, NRC_BRIDGE));

            let mut async_ncb = std::mem::zeroed::<Ncb>();
            async_ncb.ncb_command = NCBRESET | ASYNCH;
            assert_eq!(netbios((&mut async_ncb as *mut Ncb).cast()), NRC_ILLCMD);

            let mut unknown_cmd = std::mem::zeroed::<Ncb>();
            unknown_cmd.ncb_command = 0x00;
            unknown_cmd.ncb_lana_num = DEFAULT_LANA;
            assert_eq!(netbios((&mut unknown_cmd as *mut Ncb).cast()), NRC_ILLCMD);
        }
    }

    #[test]
    fn reset_and_name_table_share_state_between_ncb_and_netp_helpers() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_uninitialized_for_test();
        unsafe {
            assert_eq!(NetpNetBiosReset(7), NERR_NETWORK_ERROR);
            assert_eq!(NetpNetBiosAddName(b"NODE\0".as_ptr(), 7, null_mut()), NERR_NETWORK_ERROR);
            assert_eq!(NetpNetBiosDelName(b"NODE\0".as_ptr(), 7), NERR_NETWORK_ERROR);

            // Adapter 0 requires reset before use (NRC_ENVNOTDEF).
            let mut num_slot = [0x99u8; 3];
            assert_eq!(
                NetpNetBiosAddName(b"NODE\0".as_ptr(), 0, num_slot.as_mut_ptr().add(1)),
                NERR_NETWORK_ERROR
            );
            assert_eq!(num_slot[1], 0x99);

            let mut reset_ncb = std::mem::zeroed::<Ncb>();
            reset_ncb.ncb_command = NCBRESET;
            reset_ncb.ncb_lana_num = 0;
            assert_eq!(netbios((&mut reset_ncb as *mut Ncb).cast()), NRC_GOODRET);

            // Invalid name inputs rejected.
            assert_eq!(NetpNetBiosAddName(null(), 0, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NetpNetBiosAddName(b"\0".as_ptr(), 0, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                NetpNetBiosAddName(b"*WILD\0".as_ptr(), 0, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosAddName(b"   \0".as_ptr(), 0, null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Add formatted 16-byte names via NetpNetBiosAddName and Netbios(NCBADDNAME).
            let mut srv03 = [0u8; NCBNAMSZ];
            let mut srv20 = [0u8; NCBNAMSZ];
            assert_eq!(
                super::super::NetpStringToNetBiosName(
                    srv03.as_mut_ptr(),
                    to_wide_z("NBHOST").as_ptr(),
                    NAMETYPE_COMPUTER,
                    0x03,
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                super::super::NetpStringToNetBiosName(
                    srv20.as_mut_ptr(),
                    to_wide_z("NBHOST").as_ptr(),
                    NAMETYPE_COMPUTER,
                    0x20,
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                NetpNetBiosAddName(srv03.as_ptr(), 0, num_slot.as_mut_ptr().add(1)),
                NERR_SUCCESS
            );
            assert_eq!(num_slot[0], 0x99);
            assert_eq!(num_slot[1], MIN_NAME_NUM);
            assert_eq!(num_slot[2], 0x99);

            // Duplicate fails across both NCB and NetpNetBiosAddName.
            assert_eq!(NetpNetBiosAddName(srv03.as_ptr(), 0, null_mut()), NERR_ALREADY_EXISTS);
            let mut add_ncb = std::mem::zeroed::<Ncb>();
            add_ncb.ncb_command = NCBADDNAME;
            add_ncb.ncb_name = srv03;
            assert_eq!(netbios((&mut add_ncb as *mut Ncb).cast()), NRC_DUPNAME);

            // Distinct suffix added via NCBADDNAME coexists and is visible to NCBASTAT.
            add_ncb.ncb_name = srv20;
            assert_eq!(netbios((&mut add_ncb as *mut Ncb).cast()), NRC_GOODRET);
            assert_eq!(add_ncb.ncb_num, MIN_NAME_NUM + 1);

            let mut astat_buf = [0u8; size_of::<AdapterStatus>() + 4 * size_of::<NameBuffer>()];
            let mut astat_ncb = std::mem::zeroed::<Ncb>();
            astat_ncb.ncb_command = NCBASTAT;
            astat_ncb.ncb_buffer = astat_buf.as_mut_ptr();
            astat_ncb.ncb_length = astat_buf.len() as u16;
            astat_ncb.ncb_callname = *b"*               ";
            assert_eq!(netbios((&mut astat_ncb as *mut Ncb).cast()), NRC_GOODRET);
            let astat = astat_buf.as_ptr().cast::<AdapterStatus>().read_unaligned();
            assert_eq!(astat.name_count, 2);

            // Delete via NCBDELNAME removes name added via NetpNetBiosAddName.
            let mut del_ncb = std::mem::zeroed::<Ncb>();
            del_ncb.ncb_command = NCBDELNAME;
            del_ncb.ncb_name = srv03;
            assert_eq!(netbios((&mut del_ncb as *mut Ncb).cast()), NRC_GOODRET);
            assert_eq!(NetpNetBiosDelName(srv03.as_ptr(), 0), ERROR_INVALID_PARAMETER);

            // Reset wipes remaining names.
            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);
            assert_eq!(NetpNetBiosDelName(srv20.as_ptr(), 0), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn call_without_listener_fails_and_unmatched_listen_times_out_bounded() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);
            assert_eq!(NetpNetBiosAddName(b"LONELYSRV\0".as_ptr(), 0, null_mut()), NERR_SUCCESS);
            assert_eq!(NetpNetBiosAddName(b"LONELYCLI\0".as_ptr(), 0, null_mut()), NERR_SUCCESS);

            // Both names exist, but NO listener is posted -> call MUST fail with NRC_NOCALL.
            let mut lsn = 0xeeu8;
            assert_eq!(
                NetpNetBiosCall(
                    0,
                    to_wide_z("LONELYSRV").as_ptr(),
                    to_wide_z("LONELYCLI").as_ptr(),
                    &mut lsn,
                ),
                NERR_NAME_NOT_FOUND
            );
            assert_eq!(lsn, 0);

            let mut call_ncb = std::mem::zeroed::<Ncb>();
            call_ncb.ncb_command = NCBCALL;
            call_ncb.ncb_name = *b"LONELYCLI      \0";
            call_ncb.ncb_callname = *b"LONELYSRV      \0";
            assert_eq!(netbios((&mut call_ncb as *mut Ncb).cast()), NRC_NOCALL);

            // Bounded NCBLISTEN with 1 tick (500ms) times out cleanly with NRC_CMDTMO.
            let mut listen_ncb = std::mem::zeroed::<Ncb>();
            listen_ncb.ncb_command = NCBLISTEN;
            listen_ncb.ncb_name = *b"LONELYSRV      \0";
            listen_ncb.ncb_callname = *b"*               ";
            listen_ncb.ncb_rto = 1;
            assert_eq!(netbios((&mut listen_ncb as *mut Ncb).cast()), NRC_CMDTMO);
            assert_eq!((listen_ncb.ncb_retcode, listen_ncb.ncb_cmd_cplt), (NRC_CMDTMO, NRC_CMDTMO));

            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);
        }
    }

    #[test]
    fn paired_session_lifecycle_framing_partial_recv_and_delete_later() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);

            let mut srv = [0u8; NCBNAMSZ];
            let mut cli = [0u8; NCBNAMSZ];
            assert_eq!(
                super::super::NetpStringToNetBiosName(
                    srv.as_mut_ptr(),
                    to_wide_z("SRVNODE").as_ptr(),
                    NAMETYPE_COMPUTER,
                    0x03,
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                super::super::NetpStringToNetBiosName(
                    cli.as_mut_ptr(),
                    to_wide_z("CLINODE").as_ptr(),
                    NAMETYPE_COMPUTER,
                    0x00,
                ),
                NERR_SUCCESS
            );
            assert_eq!(NetpNetBiosAddName(srv.as_ptr(), 0, null_mut()), NERR_SUCCESS);
            assert_eq!(NetpNetBiosAddName(cli.as_ptr(), 0, null_mut()), NERR_SUCCESS);

            // Unaligned UTF-16 NameToCall / Sender and unaligned SessionNumber.
            let call_w = to_wide_z("srvnode");
            let send_w = to_wide_z("clinode");
            let mut call_unaligned = vec![0u8; call_w.len() * 2 + 1];
            let mut send_unaligned = vec![0u8; send_w.len() * 2 + 1];
            std::ptr::copy_nonoverlapping(
                call_w.as_ptr().cast::<u8>(),
                call_unaligned.as_mut_ptr().add(1),
                call_w.len() * 2,
            );
            std::ptr::copy_nonoverlapping(
                send_w.as_ptr().cast::<u8>(),
                send_unaligned.as_mut_ptr().add(1),
                send_w.len() * 2,
            );

            // Negative call checks.
            let mut lsn_buf = [0xeeu8; 3];
            assert_eq!(
                NetpNetBiosCall(
                    0,
                    to_wide_z("MISSING").as_ptr(),
                    send_w.as_ptr(),
                    lsn_buf.as_mut_ptr().add(1),
                ),
                NERR_NAME_NOT_FOUND
            );
            assert_eq!(lsn_buf[1], 0);
            assert_eq!(
                NetpNetBiosCall(
                    0,
                    call_w.as_ptr(),
                    to_wide_z("UNKNOWN_SENDER").as_ptr(),
                    lsn_buf.as_mut_ptr().add(1),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosCall(0, call_w.as_ptr(), send_w.as_ptr(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosCall(0, to_wide_z("").as_ptr(), send_w.as_ptr(), &mut lsn_buf[1]),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosCall(0, to_wide_z("*BAD").as_ptr(), send_w.as_ptr(), &mut lsn_buf[1]),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosCall(
                    0,
                    to_wide_z("SEVENTEEN_CHAR_NM").as_ptr(),
                    send_w.as_ptr(),
                    &mut lsn_buf[1],
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosCall(0, to_wide_z("café").as_ptr(), send_w.as_ptr(), &mut lsn_buf[1]),
                ERROR_INVALID_PARAMETER
            );

            // Start blocking NCBLISTEN on a background thread (wildcard caller filter).
            let srv_for_thread = srv;
            let listen_thread = std::thread::spawn(move || {
                let mut ncb = std::mem::zeroed::<Ncb>();
                ncb.ncb_command = NCBLISTEN;
                ncb.ncb_lana_num = 0;
                ncb.ncb_name = srv_for_thread;
                ncb.ncb_callname = *b"*               ";
                ncb.ncb_rto = 4;
                let rc = netbios((&mut ncb as *mut Ncb).cast());
                (rc, ncb.ncb_lsn, ncb.ncb_callname)
            });
            assert!(wait_for_listen_outstanding(0));

            // Pair caller via NetpNetBiosCall with unaligned wide pointers and out byte.
            assert_eq!(
                NetpNetBiosCall(
                    0,
                    call_unaligned.as_ptr().add(1).cast::<u16>(),
                    send_unaligned.as_ptr().add(1).cast::<u16>(),
                    lsn_buf.as_mut_ptr().add(1),
                ),
                NERR_SUCCESS
            );
            assert_eq!((lsn_buf[0], lsn_buf[2]), (0xee, 0xee));
            let cli_lsn = lsn_buf[1];
            assert!(cli_lsn >= MIN_LSN);

            let (listen_rc, srv_lsn, listen_callname) = listen_thread.join().unwrap();
            assert_eq!(listen_rc, NRC_GOODRET);
            assert!(srv_lsn >= MIN_LSN);
            assert_ne!(cli_lsn, srv_lsn);
            assert_eq!(listen_callname, cli);

            // Deleting a name with an active session returns NERR_DeleteLater.
            assert_eq!(NetpNetBiosDelName(srv.as_ptr(), 0), NERR_DELETE_LATER);
            assert_eq!(NetpNetBiosAddName(srv.as_ptr(), 0, null_mut()), NERR_ALREADY_EXISTS);
            let mut lsn2 = 0u8;
            assert_eq!(
                NetpNetBiosCall(0, call_w.as_ptr(), send_w.as_ptr(), &mut lsn2),
                NERR_NAME_NOT_FOUND
            );

            // Send from caller endpoint -> must arrive on server endpoint (not self-echo).
            assert_eq!(NetpNetBiosSend(0, cli_lsn, null(), 4), ERROR_INVALID_PARAMETER);
            assert_eq!(NetpNetBiosSend(0, 99, b"hi".as_ptr(), 2), NERR_NETWORK_ERROR);
            assert_eq!(NetpNetBiosSend(0, cli_lsn, b"0123456789".as_ptr(), 10), NERR_SUCCESS);
            assert_eq!(NetpNetBiosSend(0, cli_lsn, b"".as_ptr(), 0), NERR_SUCCESS);
            assert_eq!(NetpNetBiosSend(0, cli_lsn, b"tail".as_ptr(), 4), NERR_SUCCESS);

            // Invalid EventHandle rejected without consuming queued message on srv_lsn.
            let mut rx_store = [0xbbu8; 20];
            let mut cnt_store = [0xccu8; 4];
            assert_eq!(
                NetpNetBiosReceive(
                    0,
                    srv_lsn,
                    rx_store.as_mut_ptr().add(1),
                    4,
                    INVALID_HANDLE_VALUE,
                    cnt_store.as_mut_ptr().add(1).cast::<u16>(),
                ),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                NetpNetBiosReceive(
                    0,
                    srv_lsn,
                    null_mut(),
                    4,
                    null_mut(),
                    cnt_store.as_mut_ptr().add(1).cast::<u16>(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetpNetBiosReceive(0, srv_lsn, rx_store.as_mut_ptr(), 4, null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Partial receive (4 of 10 bytes -> NRC_INCOMP -> NERR_NetworkError) with EventHandle.
            let ev = CreateEventW(null_mut(), 1, 0, null());
            assert!(!ev.is_null());
            assert_eq!(
                NetpNetBiosReceive(
                    0,
                    srv_lsn,
                    rx_store.as_mut_ptr().add(1),
                    4,
                    ev,
                    cnt_store.as_mut_ptr().add(1).cast::<u16>(),
                ),
                NERR_NETWORK_ERROR
            );
            assert_eq!(u16::from_le_bytes([cnt_store[1], cnt_store[2]]), 4);
            assert_eq!(&rx_store[1..5], b"0123");
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);

            // Receive remainder of first message (6 bytes -> NERR_SUCCESS).
            assert_eq!(
                NetpNetBiosReceive(
                    0,
                    srv_lsn,
                    rx_store.as_mut_ptr().add(1),
                    16,
                    ev,
                    cnt_store.as_mut_ptr().add(1).cast::<u16>(),
                ),
                NERR_SUCCESS
            );
            assert_eq!(u16::from_le_bytes([cnt_store[1], cnt_store[2]]), 6);
            assert_eq!(&rx_store[1..7], b"456789");

            // Receive 0-byte message cleanly.
            assert_eq!(
                NetpNetBiosReceive(
                    0,
                    srv_lsn,
                    rx_store.as_mut_ptr().add(1),
                    0,
                    null_mut(),
                    cnt_store.as_mut_ptr().add(1).cast::<u16>(),
                ),
                NERR_SUCCESS
            );
            assert_eq!(u16::from_le_bytes([cnt_store[1], cnt_store[2]]), 0);

            // Receive third message ("tail") via NCBRECV.
            let mut recv_ncb = std::mem::zeroed::<Ncb>();
            recv_ncb.ncb_command = NCBRECV;
            recv_ncb.ncb_lsn = srv_lsn;
            recv_ncb.ncb_buffer = rx_store.as_mut_ptr().add(1);
            recv_ncb.ncb_length = 16;
            assert_eq!(netbios((&mut recv_ncb as *mut Ncb).cast()), NRC_GOODRET);
            assert_eq!(recv_ncb.ncb_length, 4);
            assert_eq!(&rx_store[1..5], b"tail");

            // Reverse direction: server sends via NCBSEND, client receives via NetpNetBiosReceive.
            let mut reply = *b"pong!";
            let mut send_ncb = std::mem::zeroed::<Ncb>();
            send_ncb.ncb_command = NCBSEND;
            send_ncb.ncb_lsn = srv_lsn;
            send_ncb.ncb_buffer = reply.as_mut_ptr();
            send_ncb.ncb_length = reply.len() as u16;
            assert_eq!(netbios((&mut send_ncb as *mut Ncb).cast()), NRC_GOODRET);

            assert_eq!(
                NetpNetBiosReceive(
                    0,
                    cli_lsn,
                    rx_store.as_mut_ptr().add(1),
                    16,
                    null_mut(),
                    cnt_store.as_mut_ptr().add(1).cast::<u16>(),
                ),
                NERR_SUCCESS
            );
            assert_eq!(u16::from_le_bytes([cnt_store[1], cnt_store[2]]), 5);
            assert_eq!(&rx_store[1..6], b"pong!");
            assert_eq!((cnt_store[0], cnt_store[3]), (0xcc, 0xcc));

            // Hangup caller side marks peer closed; deferred SRVNODE waits for srv_lsn hangup.
            assert_eq!(NetpNetBiosHangup(0, cli_lsn), NERR_SUCCESS);
            assert_eq!(NetpNetBiosHangup(0, cli_lsn), NERR_NETWORK_ERROR);
            assert_eq!(NetpNetBiosSend(0, cli_lsn, b"x".as_ptr(), 1), NERR_NETWORK_ERROR);
            assert_eq!(NetpNetBiosSend(0, srv_lsn, b"x".as_ptr(), 1), NERR_NETWORK_ERROR);
            assert_eq!(NetpNetBiosAddName(srv.as_ptr(), 0, null_mut()), NERR_ALREADY_EXISTS);

            // Hangup server side via NCBHANGUP purges deferred SRVNODE.
            let mut hu_ncb = std::mem::zeroed::<Ncb>();
            hu_ncb.ncb_command = NCBHANGUP;
            hu_ncb.ncb_lsn = srv_lsn;
            assert_eq!(netbios((&mut hu_ncb as *mut Ncb).cast()), NRC_GOODRET);
            assert_eq!(NetpNetBiosAddName(srv.as_ptr(), 0, null_mut()), NERR_SUCCESS);

            assert_ne!(CloseHandle(ev), 0);
            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);
        }
    }

    #[test]
    fn cross_thread_paired_exchange_peer_hangup_and_reset_wake() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);
            assert_eq!(NetpNetBiosAddName(b"PEER_A\0".as_ptr(), 0, null_mut()), NERR_SUCCESS);
            assert_eq!(NetpNetBiosAddName(b"PEER_B\0".as_ptr(), 0, null_mut()), NERR_SUCCESS);

            // Pair PEER_A (exact-caller NCBLISTEN) with PEER_B (NetpNetBiosCall).
            let listen_thread = std::thread::spawn(|| {
                let mut ncb = std::mem::zeroed::<Ncb>();
                ncb.ncb_command = NCBLISTEN;
                ncb.ncb_name = *b"PEER_A         \0";
                ncb.ncb_callname = *b"PEER_B         \0";
                ncb.ncb_rto = 4;
                let rc = netbios((&mut ncb as *mut Ncb).cast());
                (rc, ncb.ncb_lsn)
            });
            assert!(wait_for_listen_outstanding(0));

            let mut cli_lsn = 0u8;
            assert_eq!(
                NetpNetBiosCall(
                    0,
                    to_wide_z("PEER_A").as_ptr(),
                    to_wide_z("PEER_B").as_ptr(),
                    &mut cli_lsn,
                ),
                NERR_SUCCESS
            );
            let (listen_rc, srv_lsn) = listen_thread.join().unwrap();
            assert_eq!(listen_rc, NRC_GOODRET);
            assert_ne!(cli_lsn, srv_lsn);

            let ev = CreateEventW(null_mut(), 1, 0, null());
            assert!(!ev.is_null());

            // Cross-thread send from cli_lsn wakes blocked receive on srv_lsn.
            let sender_thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                NetpNetBiosSend(0, cli_lsn, b"wakeup".as_ptr(), 6)
            });

            let mut buf = [0u8; 16];
            let mut got = 0u16;
            assert_eq!(
                NetpNetBiosReceive(0, srv_lsn, buf.as_mut_ptr(), 16, ev, &mut got),
                NERR_SUCCESS
            );
            assert_eq!(sender_thread.join().unwrap(), NERR_SUCCESS);
            assert_eq!(got, 6);
            assert_eq!(&buf[..6], b"wakeup");
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);

            // Empty-queue receive on cli_lsn times out cleanly (proving no self-echo) and signals event.
            assert_ne!(ResetEvent(ev), 0);
            got = 77;
            assert_eq!(
                NetpNetBiosReceive(0, cli_lsn, buf.as_mut_ptr(), 16, ev, &mut got),
                NERR_NETWORK_ERROR
            );
            assert_eq!(got, 0);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);

            // Peer hangup (cli_lsn) immediately wakes blocked receive on srv_lsn with NRC_SCLOSED.
            assert_ne!(ResetEvent(ev), 0);
            let hangup_thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                NetpNetBiosHangup(0, cli_lsn)
            });
            got = 99;
            assert_eq!(
                NetpNetBiosReceive(0, srv_lsn, buf.as_mut_ptr(), 16, ev, &mut got),
                NERR_NETWORK_ERROR
            );
            assert_eq!(hangup_thread.join().unwrap(), NERR_SUCCESS);
            assert_eq!(got, 0);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(NetpNetBiosHangup(0, srv_lsn), NERR_SUCCESS);

            // Adapter reset immediately wakes a blocked NCBLISTEN with NRC_CMDCAN.
            let reset_listen = std::thread::spawn(|| {
                let mut ncb = std::mem::zeroed::<Ncb>();
                ncb.ncb_command = NCBLISTEN;
                ncb.ncb_name = *b"PEER_A         \0";
                ncb.ncb_callname = *b"*               ";
                ncb.ncb_rto = 6;
                let rc = netbios((&mut ncb as *mut Ncb).cast());
                (rc, ncb.ncb_retcode, ncb.ncb_cmd_cplt)
            });
            assert!(wait_for_listen_outstanding(0));
            assert_eq!(NetpNetBiosReset(0), NERR_SUCCESS);
            assert_eq!(reset_listen.join().unwrap(), (NRC_CMDCAN, NRC_CMDCAN, NRC_CMDCAN));

            assert_ne!(CloseHandle(ev), 0);
        }
    }
}
