//! Legacy Windows 2000 (`5.0.2195`) `dnsapi.dll` registration lifecycle and
//! service-notification exports replacing 14 Wine 12 stubs in
//! `db/wine12_exports.tsv`:
//! - `DnsAsyncRegisterInit`, `DnsAsyncRegisterTerm`,
//!   `DnsAsyncRegisterHostAddrs_A`, `DnsAsyncRegisterHostAddrs_UTF8`,
//!   `DnsAsyncRegisterHostAddrs_W`
//! - `DnsDhcpSrvRegisterInit`, `DnsDhcpSrvRegisterTerm`,
//!   `DnsDhcpSrvRegisterHostName_W`
//! - `DnsServiceNotificationRegister_A`, `DnsServiceNotificationRegister_UTF8`,
//!   `DnsServiceNotificationRegister_W`,
//!   `DnsServiceNotificationDeregister_A`,
//!   `DnsServiceNotificationDeregister_UTF8`,
//!   `DnsServiceNotificationDeregister_W`
//!
//! # Static retail ABI evidence (MSDL + Windows SDK / mingw-w64 `windns.h`)
//! Verified read-only via `llvm-objdump -d --no-show-raw-insn --print-imm-hex`,
//! CodeView MSF 2.0/7.0 PDB public symbol parsing, and NDR proc format decoding
//! against official Microsoft retail builds:
//! - Windows 2000 SP4 `5.0.2195.7280` (`dnsapi.dll`, `Machine=0x014c`,
//!   `TimeDateStamp=0x49EC2B84`, `SizeOfImage=0x25000`, `ImageBase=0x77980000`,
//!   MSDL key `49EC2B8425000`, SHA-256
//!   `80ac63f7d2af2ee4203389add6fc4ef3785ee627a31353afc7db9666d4976070`) +
//!   matched `dnsapi.dbg` (`c2ce4b5a...`) & NB10 `dnsapi.pdb` (`3F63523020`,
//!   SHA-256 `85d74241bcee84f6657830286d60328c55594b42b4bfe1925f06b4e14a17b61d`):
//!   - `_DnsAsyncRegisterInit@4` (`0x06250`), `_DnsAsyncRegisterTerm@0` (`0x065d9`),
//!     `_DnsAsyncRegisterHostAddrs_UTF8@40` (`0x0682d`),
//!     `_DnsAsyncRegisterHostAddrs_A@40` (`0x06d3d`),
//!     `_DnsAsyncRegisterHostAddrs_W@40` (`0x06d67`),
//!     `_WriteUpdateEntryToRegistry@4` (`0x075ed`),
//!     `_ProcessUpdateEntry@8` (`0x081ab`), `_GetDnsRecordFromUpdateEntry@8` (`0x09411`),
//!     `_ReplacePTRRecordsForUpdateEntry@4` (`0x09804`), `_LogHostEntries@8` (`0x0b244`),
//!     `_registerUpdateStatus@8` (`0x0b3fc`).
//!   - `_DnsDhcpSrvRegisterInit@0` (`0x1020c`), `_DnsDhcpSrvRegisterTerm@0` (`0x103a8`),
//!     `_DnsDhcpSrvRegisterHostName_W@48` (`0x1044a`), `_DynDnsRegisterEntries@0` (`0x1065b`),
//!     `_DynDnsAddForward@32` (`0x0fcbc`), `_DynDnsDeleteForwards@12` (`0x0fd5e`),
//!     `_DynDnsAddEntry@40` (`0x0fe1d`), `_DynDnsDeleteEntry@36` (`0x0ff52`).
//!   - `_DnsServiceNotificationRegister_UTF8@8` (`0x0cb51`),
//!     `_DnsServiceNotificationRegister_A@8` (`0x0cb81`),
//!     `_DnsServiceNotificationRegister_W@8` (`0x0cbb1`),
//!     `_DnsServiceNotificationDeregister_UTF8@4` (`0x0cc40`),
//!     `_DnsServiceNotificationDeregister_A@4` (`0x0cc6c`),
//!     `_DnsServiceNotificationDeregister_W@4` (`0x0cc98`),
//!     `_CRrRegisterParamChange@12` (`0x1d7d8`, NDR opnum 12),
//!     `_CRrDeregisterParamChange@8` (`0x1d7f2`, NDR opnum 13).
//! - Windows XP SP3 `5.1.2600.6089` (`dnsapi.dll`, MSDL key `4D6F3AFD27000`,
//!   SHA-256 `c1d22c133c2bc7f0d7eee5bc39bfdc60d21fc8f5cd086302ab6781917552b022`):
//!   confirms `DnsDhcpSrvRegisterInit` 0-arg thunk (`0x14554`) and
//!   `DnsDhcpSrvRegisterHostName` by-value `REGISTER_HOST_ENTRY` (`0x14644`).
//! - Windows 10 x64 `dnsapi.dll` (`Machine=0x8664`, `TimeDateStamp=0x5B347246`,
//!   `SizeOfImage=0xA8000`, SHA-256 `29ef4f6b8ca3bb8e...`) + matched RSDS
//!   `dnsapi.pdb` (`EC3C40700A18495497CC27D7915EC3561`, SHA-256
//!   `36db308f1accfe7143735c0b84780a536b7fbe208e69d11053c9cc3db6888a67`):
//!   - Confirms Win64 `REGISTER_HOST_ENTRY` layout (`24` bytes: `16`-byte
//!     8-byte-aligned `IP6_ADDRESS`/`IP4_ADDRESS` union + `DWORD dwOptions` +
//!     `4`-byte tail pad, passed by hidden pointer in `rcx` for by-value
//!     `DnsDhcpSrvRegisterHostName` at `0x3a570`, matching `#ifdef _WIN64 QWORD
//!     IP6Qword[2]` in `windns.h`).
//!   - Confirms Win64 `REGISTER_HOST_STATUS` layout (`16` bytes: `HANDLE
//!     hDoneEvent` at `+0`, `DWORD dwStatus` at `+8`, at `0x39a28`).
//!   - Confirms `DnsDhcpRegisterInit` (`0x22490`) returning `0x10dd`
//!     (`ERROR_INVALID_OPERATION`) when dynamic updates are disabled and
//!     idempotent `DnsDhcpSrvRegisterInit`/`Term` lifecycle (`0x3a750`/`0x3a940`).
//!
//! All state is strictly guest-local and isolated in memory plus the guest
//! virtual registry/SCM: zero host mutations and zero outbound guest networking.

use super::{
    checked_record_set, dns_validate_name_units, local, make_flags, rd_data_ptr, rd_hdr,
    read_str_charset, wr_data_ptr, wr_data_u32, wr_hdr, DnsFree,
    DnsGetMaxNumberOfAddressesToRegister, DnsGetPrimaryDomainName_UTF8,
    DnsIsAdapterDomainNameRegistrationEnabled, DnsIsDynamicRegistrationEnabled, DnsRecordHeader,
    DnsRecordListFree, DNS_CHARSET_UTF8, DNS_ERROR_NON_RFC_NAME, DNS_FREE_FLAT,
    DNS_FREE_RECORD_LIST, DNS_MAX_NAME_LENGTH, DNS_NAME_DOMAIN, DNS_RECORD_HEADER_SIZE,
    DNS_RECORD_MIN_SIZE, DNS_SECTION_ANSWER, DNS_TYPE_A, DNS_TYPE_AAAA, DNS_TYPE_PTR,
};
use crate::advapi32::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, RegCloseKey,
    RegCreateKeyExW, RegDeleteKeyW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    SERVICE_STATUS,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::string::MultiByteToWideChar;
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::threads::SetEvent;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
    ERROR_NO_MORE_ITEMS, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS,
};
use crate::types::{DWORD, FALSE, HANDLE, LONG, LPCSTR, LPCWSTR, LPVOID, WORD};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ptr::{copy_nonoverlapping, null, null_mut, read_unaligned, write_unaligned};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::ThreadId;

// Win32 / DNS status codes verified against W2K SP4 & Win10 x64 binaries.
const ERROR_SERVICE_DOES_NOT_EXIST: DWORD = 1060; // 0x424
const ERROR_SERVICE_NOT_ACTIVE: DWORD = 1062; // 0x426
const ERROR_INTERNAL_ERROR: DWORD = 1359; // 0x54f
const ERROR_INVALID_OPERATION: DWORD = 4317; // 0x10dd
const DNS_ERROR_TRY_AGAIN_LATER: DWORD = 9554; // 0x2552

// `REGISTER_HOST_ENTRY.dwOptions` flags (`_LogHostEntries@8`, `_DnsDhcpSrvRegisterHostName_W@48`).
const REGISTER_HOST_A: DWORD = 0x0000_0001;
const REGISTER_HOST_PTR: DWORD = 0x0000_0002;
const REGISTER_HOST_AAAA: DWORD = 0x0000_0008;

// `DnsAsyncRegisterHostAddrs_*` `dwFlags` bits (`0x77986906`, `0x77986a5d`).
const DYNDNS_REG_RAS: DWORD = 0x0000_0010;
const DYNDNS_REG_DEREGISTER: DWORD = 0x0000_0020;

// `DnsDhcpSrvRegisterHostName_W` `dwFlags` bits (`0x7799045b..0x779904d9`).
const DYNDNS_DELETE_ENTRY: DWORD = 0x0000_0001;
const DYNDNS_ADD_ENTRY: DWORD = 0x0000_0002;
const DYNDNS_REG_FWD: DWORD = 0x0000_0004;

// `DnsDhcpSrvRegisterHostName_W` callback status codes (`0x77990904`, `0x7799099d`, `0x77990a58`).
const DNSSRV_SUCCESS: DWORD = 0x0000_0000;
const DNSSRV_FWD_FAILED: DWORD = 0x0000_0001;
const DNSSRV_FAILED: DWORD = 0xFFFF_FFFF;

// `RegisteredFlags` bitmask written under `HKLM\<root>\<adapter>` (`0x7798775c..0x77987772`).
const REG_FLAG_FWD: DWORD = 0x0000_0001;
const REG_FLAG_PRI: DWORD = 0x0000_0002;
const REG_FLAG_PTR: DWORD = 0x0000_0004;

// Registry & SCM constants.
const HKEY_LOCAL_MACHINE_VAL: usize = 0x8000_0002;
const KEY_READ_ACCESS: u32 = 0x0002_0019;
const KEY_READ_WRITE_ACCESS: u32 = 0x0002_001F;
const REG_SZ_TYPE: u32 = 1;
const REG_BINARY_TYPE: u32 = 3;
const REG_DWORD_TYPE: u32 = 4;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;

const SC_MANAGER_CONNECT: u32 = 0x0001;
const SERVICE_CONTROL_ACCESS: u32 = 0x01C0; // PAUSE_CONTINUE | INTERROGATE | USER_DEFINED_CONTROL

const CP_ACP: u32 = 0;
const CP_UTF8: u32 = 65001;

// Bounds preventing unbounded guest reads or aggregate table/registry growth.
const MAX_REG_KEY_BYTES: usize = 512;
const MAX_ASYNC_ROOT_EXTRA_SEGMENTS: usize = 4;
const MAX_ADAPTER_NAME_CHARS: usize = 256;
const MAX_SERVICE_NAME_CHARS: usize = 256;
const MAX_HOST_ADDR_COUNT: usize = 1024;
const MAX_DNS_SERVER_COUNT: usize = 4096;
const MAX_TRACKED_ADAPTERS: usize = 256;
const MAX_TOTAL_TRACKED_PTR_RECORDS: usize = 4096;
const MAX_ASYNC_STATE_BYTES: usize = 1024 * 1024; // 1 MiB aggregate tracked + registry budget
const MAX_RESET_ENUM_KEYS: u32 = 4096;
const MAX_DHCP_QUEUE_COUNT: usize = 250; // 0xfa (`0x779904ee`)
const MAX_SERVICE_NOTIFICATIONS: usize = 256;
const MAX_SERVICE_NOTIFY_BYTES: usize = 64 * 1024; // 64 KiB aggregate subscriber budget

const DEFAULT_REGISTRATION_TTL: DWORD = 1200; // 0x4b0 (`0x7798646b`)

const TCPIP_PARAMS_KEY: &str = r"System\CurrentControlSet\Services\Tcpip\Parameters";
const DEFAULT_ASYNC_ROOT_KEY: &str =
    r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters";
const ASYNC_ROOT_BASE_SEGMENTS: &[&str] = &[
    "System",
    "CurrentControlSet",
    "Services",
    "Tcpip",
    "Parameters",
    "DNSRegisteredAdapters",
];
const CLASS_DYNDNS_ROOT: &str = "DynDnsRootClass";
const CLASS_ADAPTER_NAME: &str = "AdapterNameClass";

/// Win64 `REGISTER_HOST_ENTRY` (`windns.h`: `#ifdef _WIN64 QWORD IP6Qword[2]`,
/// verified at `DnsDhcpSrvRegisterHostName` `0x18003a57a` in Win10 x64 `dnsapi.dll`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RegisterHostEntry {
    pub addr: [u64; 2],
    pub dw_options: DWORD,
    pub _pad: DWORD,
}

/// Win64 `REGISTER_HOST_STATUS` (verified at `0x180039a28` in Win10 x64 `dnsapi.dll`
/// and `_registerUpdateStatus@8` `0x7798b3fc` in Win2000 SP4 `dnsapi.dll`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RegisterHostStatus {
    pub h_done_event: HANDLE,
    pub dw_status: DWORD,
    pub _pad: DWORD,
}

const REGISTER_HOST_ENTRY_MIN_READ: usize = 20; // Addr[16] + dwOptions[4] (matches both x86-20 and x64-24)

const _: () = {
    assert!(std::mem::size_of::<RegisterHostEntry>() == 24);
    assert!(std::mem::align_of::<RegisterHostEntry>() == 8);
    assert!(std::mem::offset_of!(RegisterHostEntry, dw_options) == 16);
    assert!(std::mem::size_of::<RegisterHostStatus>() == 16);
    assert!(std::mem::align_of::<RegisterHostStatus>() == 8);
    assert!(std::mem::offset_of!(RegisterHostStatus, dw_status) == 8);
};

// ---------------------------------------------------------------------------
// Isolated per-family guest state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct OwnedHostEntry {
    raw_addr: [u8; 16],
    options: DWORD,
}

impl OwnedHostEntry {
    fn ip4(&self) -> DWORD {
        u32::from_ne_bytes([
            self.raw_addr[0],
            self.raw_addr[1],
            self.raw_addr[2],
            self.raw_addr[3],
        ])
    }

    fn is_zero_for_options(&self) -> bool {
        if (self.options & REGISTER_HOST_A) != 0 {
            self.ip4() == 0
        } else if (self.options & REGISTER_HOST_AAAA) != 0 {
            self.raw_addr.iter().all(|&b| b == 0)
        } else {
            self.ip4() == 0
        }
    }
}

#[derive(Clone, Default)]
struct AdapterRegistration {
    fqdns_a: Vec<String>,
    fqdns_aaaa: Vec<String>,
    ptr_records: Vec<(String, String)>, // (reverse_name, target_fqdn)
    accounted_bytes: usize,
}

impl AdapterRegistration {
    fn compute_bytes(&self, adapter_key_len: usize, reg_payload_bytes: usize) -> usize {
        let mut total = std::mem::size_of::<Self>()
            .saturating_add(adapter_key_len)
            .saturating_add(reg_payload_bytes);
        for s in &self.fqdns_a {
            total = total.saturating_add(s.len());
        }
        for s in &self.fqdns_aaaa {
            total = total.saturating_add(s.len());
        }
        for (rev, target) in &self.ptr_records {
            total = total.saturating_add(rev.len()).saturating_add(target.len());
        }
        total
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AsyncPhase {
    Uninitialized,
    Initializing,
    Running,
    Terminating,
}

struct AsyncRegState {
    phase: AsyncPhase,
    generation: u64,
    root_reg_key: String,
    allow_wan_updates: bool,
    register_ptrs: bool,
    default_ttl: DWORD,
    active_by_thread: std::collections::HashMap<ThreadId, usize>,
    adapters: BTreeMap<String, AdapterRegistration>,
    total_bytes: usize,
    total_ptrs: usize,
    reserved_new_adapters: usize,
    reserved_bytes: usize,
    reserved_ptrs: usize,
}

impl Default for AsyncRegState {
    fn default() -> Self {
        Self {
            phase: AsyncPhase::Uninitialized,
            generation: 0,
            root_reg_key: String::new(),
            allow_wan_updates: true,
            register_ptrs: true,
            default_ttl: DEFAULT_REGISTRATION_TTL,
            active_by_thread: Default::default(),
            adapters: BTreeMap::new(),
            total_bytes: 0,
            total_ptrs: 0,
            reserved_new_adapters: 0,
            reserved_bytes: 0,
            reserved_ptrs: 0,
        }
    }
}

impl AsyncRegState {
    fn remove_adapter(&mut self, adapter_key: &str) -> Option<AdapterRegistration> {
        let prev = self.adapters.remove(adapter_key)?;
        self.total_bytes = self.total_bytes.saturating_sub(prev.accounted_bytes);
        self.total_ptrs = self.total_ptrs.saturating_sub(prev.ptr_records.len());
        Some(prev)
    }

    fn insert_adapter(
        &mut self,
        adapter_key: String,
        reg: AdapterRegistration,
    ) -> Option<AdapterRegistration> {
        let added_bytes = reg.accounted_bytes;
        let added_ptrs = reg.ptr_records.len();
        let prev = self.adapters.insert(adapter_key, reg);
        if let Some(ref old) = prev {
            self.total_bytes = self.total_bytes.saturating_sub(old.accounted_bytes);
            self.total_ptrs = self.total_ptrs.saturating_sub(old.ptr_records.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(added_bytes);
        self.total_ptrs = self.total_ptrs.saturating_add(added_ptrs);
        prev
    }
}

struct AsyncRegSync {
    state: Mutex<AsyncRegState>,
    cvar: Condvar,
}

fn async_reg_sync() -> &'static AsyncRegSync {
    static STATE: OnceLock<AsyncRegSync> = OnceLock::new();
    STATE.get_or_init(|| AsyncRegSync {
        state: Mutex::new(AsyncRegState::default()),
        cvar: Condvar::new(),
    })
}

struct AsyncInitRollbackGuard {
    armed: bool,
}

impl Drop for AsyncInitRollbackGuard {
    fn drop(&mut self) {
        if self.armed {
            let sync = async_reg_sync();
            let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.phase == AsyncPhase::Initializing {
                st.phase = AsyncPhase::Uninitialized;
                sync.cvar.notify_all();
            }
        }
    }
}

struct AsyncInFlightGuard {
    tid: ThreadId,
    active: bool,
}

impl AsyncInFlightGuard {
    fn finish(mut self) {
        self.release();
    }

    fn release(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let sync = async_reg_sync();
        let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cnt) = st.active_by_thread.get_mut(&self.tid) {
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                st.active_by_thread.remove(&self.tid);
            }
        }
        sync.cvar.notify_all();
    }
}

impl Drop for AsyncInFlightGuard {
    fn drop(&mut self) {
        self.release();
    }
}

struct AsyncBudgetGuard {
    adapters: usize,
    bytes: usize,
    ptrs: usize,
    armed: bool,
}

impl AsyncBudgetGuard {
    fn release_locked(&mut self, st: &mut AsyncRegState) {
        if !self.armed {
            return;
        }
        self.armed = false;
        st.reserved_new_adapters = st.reserved_new_adapters.saturating_sub(self.adapters);
        st.reserved_bytes = st.reserved_bytes.saturating_sub(self.bytes);
        st.reserved_ptrs = st.reserved_ptrs.saturating_sub(self.ptrs);
    }
}

impl Drop for AsyncBudgetGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut st = async_reg_sync()
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.release_locked(&mut st);
        }
    }
}

#[derive(Default)]
struct DhcpSrvState {
    initialized: bool,
    stop_notify: bool,
    generation: u64,
    active_terminators: usize,
    in_flight: usize,
    active_by_thread: std::collections::HashMap<ThreadId, usize>,
}

struct DhcpSrvSync {
    state: Mutex<DhcpSrvState>,
    cvar: Condvar,
}

fn dhcp_srv_sync() -> &'static DhcpSrvSync {
    static STATE: OnceLock<DhcpSrvSync> = OnceLock::new();
    STATE.get_or_init(|| DhcpSrvSync {
        state: Mutex::new(DhcpSrvState::default()),
        cvar: Condvar::new(),
    })
}

struct ServiceNotifyEntry {
    service_name: String,
    control_code: DWORD,
    generation: u64,
    accounted_bytes: usize,
}

#[derive(Default)]
struct ServiceNotifyState {
    entries: BTreeMap<String, ServiceNotifyEntry>,
    total_bytes: usize,
    next_generation: u64,
}

impl ServiceNotifyState {
    fn entry_bytes(key_len: usize, service_name_len: usize) -> usize {
        std::mem::size_of::<ServiceNotifyEntry>()
            .saturating_add(key_len)
            .saturating_add(service_name_len)
    }

    fn remove_entry(&mut self, key: &str) -> Option<ServiceNotifyEntry> {
        let prev = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(prev.accounted_bytes);
        Some(prev)
    }
}

fn service_notify_state() -> &'static Mutex<ServiceNotifyState> {
    static STATE: OnceLock<Mutex<ServiceNotifyState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ServiceNotifyState::default()))
}

thread_local! {
    // Guards against infinite recursion when a guest service control handler
    // invokes `DnsAsyncRegisterHostAddrs_*` while handling a DNS PnP control.
    static ACTIVE_NOTIFY_SERVICES: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

struct ActiveNotifyGuard {
    key: String,
}

impl Drop for ActiveNotifyGuard {
    fn drop(&mut self) {
        ACTIVE_NOTIFY_SERVICES.with(|set| {
            set.borrow_mut().remove(&self.key);
        });
    }
}

struct DhcpInFlightGuard {
    tid: ThreadId,
}

impl Drop for DhcpInFlightGuard {
    fn drop(&mut self) {
        let sync = dhcp_srv_sync();
        let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_flight = st.in_flight.saturating_sub(1);
        if let Some(cnt) = st.active_by_thread.get_mut(&self.tid) {
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                st.active_by_thread.remove(&self.tid);
            }
        }
        sync.cvar.notify_all();
    }
}

struct DhcpTermGuard;

impl Drop for DhcpTermGuard {
    fn drop(&mut self) {
        let sync = dhcp_srv_sync();
        let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_terminators = st.active_terminators.saturating_sub(1);
        sync.cvar.notify_all();
    }
}

// ---------------------------------------------------------------------------
// Unaligned guest string & span readers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum StrKind {
    Ansi,
    Utf8,
    Wide,
}

unsafe fn decode_mbcs_to_string(bytes: &[u8], codepage: u32) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    if codepage == CP_UTF8 {
        if let Ok(s) = std::str::from_utf8(bytes) {
            return Some(s.to_owned());
        }
    }
    let saved = last_error();
    let len = i32::try_from(bytes.len()).ok()?;
    let needed = MultiByteToWideChar(codepage, 0, bytes.as_ptr(), len, null_mut(), 0);
    if needed <= 0 {
        set_last_error(saved);
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    let written = MultiByteToWideChar(codepage, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed);
    set_last_error(saved);
    if written <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&wide[..written as usize]))
}

unsafe fn read_opt_guest_str(
    ptr: *const u8,
    kind: StrKind,
    max_units: usize,
) -> Result<Option<String>, DWORD> {
    if ptr.is_null() {
        return Ok(None);
    }
    match kind {
        StrKind::Wide => {
            let Ok(raw) = read_terminated_bytes::<2>(ptr as usize, max_units) else {
                return Err(ERROR_INVALID_PARAMETER);
            };
            let mut units = Vec::with_capacity(raw.len() / 2);
            for chunk in raw.chunks_exact(2) {
                units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            Ok(Some(String::from_utf16_lossy(&units)))
        }
        StrKind::Ansi => {
            let Ok(raw) = read_terminated_bytes::<1>(ptr as usize, max_units) else {
                return Err(ERROR_INVALID_PARAMETER);
            };
            decode_mbcs_to_string(&raw, CP_ACP)
                .map(Some)
                .ok_or(ERROR_INVALID_PARAMETER)
        }
        StrKind::Utf8 => {
            let Ok(raw) = read_terminated_bytes::<1>(ptr as usize, max_units) else {
                return Err(ERROR_INVALID_PARAMETER);
            };
            decode_mbcs_to_string(&raw, CP_UTF8)
                .map(Some)
                .ok_or(ERROR_INVALID_PARAMETER)
        }
    }
}

fn is_valid_single_reg_segment(name: &str) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= MAX_ADAPTER_NAME_CHARS
        && name != "."
        && name != ".."
        && !name.contains("..")
        && !name.contains('\\')
        && !name.contains('/')
        && !name.contains(':')
        && !name.contains('\0')
        && !name.chars().any(|c| c.is_control())
}

fn is_valid_reg_subkey_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > MAX_REG_KEY_BYTES
        || path.starts_with('\\')
        || path.ends_with('\\')
        || path.contains('/')
        || path.contains(':')
        || path.contains('\0')
        || path.chars().any(|c| c.is_control())
    {
        return false;
    }
    for part in path.split('\\') {
        if !is_valid_single_reg_segment(part) {
            return false;
        }
    }
    true
}

/// Constrains `DnsAsyncRegisterInit` roots strictly to the dedicated DNS
/// registration cache (`HKLM\...\Tcpip\Parameters\DNSRegisteredAdapters`) or
/// a bounded non-traversal descendant under it, preventing arbitrary HKLM
/// mutations or subtree resets.
fn resolve_async_root_key(raw: Option<String>) -> Result<String, DWORD> {
    let Some(s) = raw else {
        return Ok(DEFAULT_ASYNC_ROOT_KEY.to_owned());
    };
    if !is_valid_reg_subkey_path(&s) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let parts: Vec<&str> = s.split('\\').collect();
    if parts.len() < ASYNC_ROOT_BASE_SEGMENTS.len()
        || parts.len() > ASYNC_ROOT_BASE_SEGMENTS.len() + MAX_ASYNC_ROOT_EXTRA_SEGMENTS
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    for (got, expected) in parts.iter().zip(ASYNC_ROOT_BASE_SEGMENTS.iter()) {
        if !got.eq_ignore_ascii_case(expected) {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
    let mut canonical = DEFAULT_ASYNC_ROOT_KEY.to_owned();
    for extra in &parts[ASYNC_ROOT_BASE_SEGMENTS.len()..] {
        canonical.push('\\');
        canonical.push_str(extra);
    }
    Ok(canonical)
}

fn is_allowed_async_root_key(path: &str) -> bool {
    resolve_async_root_key(Some(path.to_owned())).is_ok()
}

fn is_valid_service_name(name: &str) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= MAX_SERVICE_NAME_CHARS
        && name != "."
        && name != ".."
        && !name.contains('\\')
        && !name.contains('/')
        && !name.contains('\0')
        && !name.chars().any(|c| c.is_control())
}

fn normalize_dns_label(s: &str) -> String {
    s.trim_end_matches('.').to_ascii_lowercase()
}

fn build_fqdn(host: &str, domain: &str) -> String {
    let h = host.trim_end_matches('.');
    let d = domain.trim_start_matches('.').trim_end_matches('.');
    if d.is_empty() {
        h.to_owned()
    } else if h.is_empty() {
        d.to_owned()
    } else {
        format!("{h}.{d}")
    }
}

fn validate_fqdn(fqdn: &str) -> Result<(), LONG> {
    if fqdn.is_empty() || fqdn.len() > DNS_MAX_NAME_LENGTH {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    let units: Vec<u16> = fqdn.encode_utf16().collect();
    let rc = dns_validate_name_units(&units, DNS_NAME_DOMAIN);
    if rc == ERROR_SUCCESS as LONG || rc == DNS_ERROR_NON_RFC_NAME {
        Ok(())
    } else {
        Err(rc)
    }
}

fn ipv4_reverse_name(ip4: DWORD) -> String {
    let [a, b, c, d] = ip4.to_ne_bytes();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

// ---------------------------------------------------------------------------
// Guest registry helpers (strictly scoped to DNS registration cache & entries)
// ---------------------------------------------------------------------------

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
            self.0 = null_mut();
        }
    }
}

unsafe fn reg_read_dword_checked(hkey: HANDLE, value_name: &str) -> Result<Option<DWORD>, DWORD> {
    let val_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut raw = [0u8; 4];
    let mut cb: u32 = 4;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    match rc {
        ERROR_SUCCESS => {
            if ty == REG_DWORD_TYPE && cb == 4 {
                Ok(Some(u32::from_le_bytes(raw)))
            } else {
                Ok(None)
            }
        }
        ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA => Ok(None),
        other => Err(other),
    }
}

unsafe fn key_has_subkeys(hkey: HANDLE) -> Result<bool, DWORD> {
    let mut buf = [0u16; MAX_ADAPTER_NAME_CHARS + 1];
    let mut cch = buf.len() as u32;
    let rc = RegEnumKeyExW(
        hkey,
        0,
        buf.as_mut_ptr(),
        &mut cch,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    );
    match rc {
        ERROR_SUCCESS | ERROR_MORE_DATA => Ok(true),
        ERROR_NO_MORE_ITEMS => Ok(false),
        other => Err(other),
    }
}

/// Returns `Ok(true)` iff `hkey` is a leaf DNS adapter registration entry
/// (no child subkeys and carries `RegisteredSinceBoot` `REG_DWORD`).
unsafe fn is_dns_registration_entry_key(hkey: HANDLE) -> Result<bool, DWORD> {
    if key_has_subkeys(hkey)? {
        return Ok(false);
    }
    Ok(reg_read_dword_checked(hkey, "RegisteredSinceBoot")?.is_some())
}

unsafe fn reg_write_dword(hkey: HANDLE, value_name: &str, value: DWORD) -> u32 {
    let val_w = to_wide_z(value_name);
    let bytes = value.to_le_bytes();
    RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_DWORD_TYPE,
        bytes.as_ptr(),
        bytes.len() as u32,
    )
}

unsafe fn reg_write_sz(hkey: HANDLE, value_name: &str, value: &str) -> u32 {
    let val_w = to_wide_z(value_name);
    let data_w = to_wide_z(value);
    let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;
    RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_SZ_TYPE,
        data_w.as_ptr().cast::<u8>(),
        byte_len,
    )
}

unsafe fn reg_write_binary(hkey: HANDLE, value_name: &str, bytes: &[u8]) -> u32 {
    let val_w = to_wide_z(value_name);
    let ptr = if bytes.is_empty() {
        null()
    } else {
        bytes.as_ptr()
    };
    RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_BINARY_TYPE,
        ptr,
        bytes.len() as u32,
    )
}

unsafe fn reset_adapters_in_registry(root_subkey: &str) -> Result<(), DWORD> {
    if !is_allowed_async_root_key(root_subkey) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let root_w = to_wide_z(root_subkey);
    let mut hroot_raw: HANDLE = null_mut();
    let rc_open = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        root_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut hroot_raw,
    );
    if rc_open == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if rc_open != ERROR_SUCCESS || hroot_raw.is_null() {
        return Err(if rc_open == ERROR_SUCCESS {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            rc_open
        });
    }
    let hroot = RegKeyGuard(hroot_raw);

    let mut idx: u32 = 0;
    loop {
        if idx >= MAX_RESET_ENUM_KEYS {
            break;
        }
        let mut buf = [0u16; MAX_ADAPTER_NAME_CHARS + 1];
        let mut cch = buf.len() as u32;
        let rc = RegEnumKeyExW(
            hroot.0,
            idx,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_MORE_DATA {
            // Overlong child name cannot be a valid adapter registration entry.
            idx = idx.saturating_add(1);
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        idx = idx.saturating_add(1);

        let len = (cch as usize).min(buf.len());
        let sub = String::from_utf16_lossy(&buf[..len]);
        if !is_valid_single_reg_segment(&sub) {
            continue;
        }
        let sub_w = to_wide_z(&sub);
        let mut hchild_ro_raw: HANDLE = null_mut();
        let rc_ro = RegOpenKeyExW(
            hroot.0,
            sub_w.as_ptr(),
            0,
            KEY_READ_ACCESS,
            &mut hchild_ro_raw,
        );
        if rc_ro == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if rc_ro != ERROR_SUCCESS || hchild_ro_raw.is_null() {
            return Err(if rc_ro == ERROR_SUCCESS {
                ERROR_NOT_ENOUGH_MEMORY
            } else {
                rc_ro
            });
        }
        let hchild_ro = RegKeyGuard(hchild_ro_raw);
        if !is_dns_registration_entry_key(hchild_ro.0)? {
            continue;
        }
        drop(hchild_ro);

        let mut hchild_rw_raw: HANDLE = null_mut();
        let rc_rw = RegOpenKeyExW(
            hroot.0,
            sub_w.as_ptr(),
            0,
            KEY_READ_WRITE_ACCESS,
            &mut hchild_rw_raw,
        );
        if rc_rw == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if rc_rw != ERROR_SUCCESS || hchild_rw_raw.is_null() {
            return Err(if rc_rw == ERROR_SUCCESS {
                ERROR_NOT_ENOUGH_MEMORY
            } else {
                rc_rw
            });
        }
        let hchild_rw = RegKeyGuard(hchild_rw_raw);
        let rc_wr = reg_write_dword(hchild_rw.0, "RegisteredSinceBoot", 0);
        if rc_wr != ERROR_SUCCESS {
            return Err(rc_wr);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn write_adapter_registration_to_registry(
    root_subkey: &str,
    adapter_name: &str,
    host_name: &str,
    adapter_domain: Option<&str>,
    primary_domain: Option<&str>,
    entries: &[OwnedHostEntry],
    dns_servers: &[DWORD],
    ttl: DWORD,
    registered_flags: DWORD,
) -> Result<(), DWORD> {
    if !is_allowed_async_root_key(root_subkey) || !is_valid_single_reg_segment(adapter_name) {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let root_w = to_wide_z(root_subkey);
    let mut root_class_w = to_wide_z(CLASS_DYNDNS_ROOT);
    let mut hroot_raw: HANDLE = null_mut();
    let mut root_disp: u32 = 0;
    let rc_root = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        root_w.as_ptr(),
        0,
        root_class_w.as_mut_ptr(),
        0,
        KEY_READ_WRITE_ACCESS,
        null_mut(),
        &mut hroot_raw,
        &mut root_disp,
    );
    if rc_root != ERROR_SUCCESS || hroot_raw.is_null() {
        return Err(if rc_root == ERROR_SUCCESS {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            rc_root
        });
    }
    let hroot = RegKeyGuard(hroot_raw);

    let adapter_w = to_wide_z(adapter_name);
    let mut class_w = to_wide_z(CLASS_ADAPTER_NAME);
    let mut hkey_raw: HANDLE = null_mut();
    let mut disp: u32 = 0;
    let rc_create = RegCreateKeyExW(
        hroot.0,
        adapter_w.as_ptr(),
        0,
        class_w.as_mut_ptr(),
        0,
        KEY_READ_WRITE_ACCESS,
        null_mut(),
        &mut hkey_raw,
        &mut disp,
    );
    if rc_create != ERROR_SUCCESS || hkey_raw.is_null() {
        return Err(if rc_create == ERROR_SUCCESS {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            rc_create
        });
    }
    let hkey = RegKeyGuard(hkey_raw);

    if disp == REG_OPENED_EXISTING_KEY && !is_dns_registration_entry_key(hkey.0)? {
        return Err(ERROR_ACCESS_DENIED);
    }

    let first_srv = dns_servers.first().copied().unwrap_or(0);
    let pri_srv = if (registered_flags & REG_FLAG_PRI) != 0 {
        first_srv
    } else {
        0
    };
    let since_boot = DWORD::from(registered_flags != 0);

    let mut addr_blob = Vec::with_capacity(entries.len() * std::mem::size_of::<RegisterHostEntry>());
    for e in entries {
        addr_blob.extend_from_slice(&e.raw_addr);
        addr_blob.extend_from_slice(&e.options.to_le_bytes());
        addr_blob.extend_from_slice(&0u32.to_le_bytes());
    }
    let mut srv_blob = Vec::with_capacity(dns_servers.len() * 4);
    for &ip in dns_servers {
        srv_blob.extend_from_slice(&ip.to_ne_bytes());
    }

    let write_all = || -> Result<(), DWORD> {
        let rc = reg_write_sz(hkey.0, "HostName", host_name);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_sz(hkey.0, "DomainName", adapter_domain.unwrap_or(""));
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_sz(hkey.0, "PrimaryDomainName", primary_domain.unwrap_or(""));
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "SentUpdateToIp", first_srv);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "SentPriUpdateToIp", pri_srv);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "RegisteredTTL", ttl);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "RegisteredFlags", registered_flags);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_binary(hkey.0, "RegisteredAddresses", &addr_blob);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "RegisteredAddressCount", entries.len() as DWORD);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "RegisteredSinceBoot", since_boot);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_binary(hkey.0, "DNSServerAddresses", &srv_blob);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let rc = reg_write_dword(hkey.0, "DNSServerAddressCount", dns_servers.len() as DWORD);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        Ok(())
    };

    if let Err(rc) = write_all() {
        drop(hkey);
        if disp == REG_CREATED_NEW_KEY {
            let _ = RegDeleteKeyW(hroot.0, adapter_w.as_ptr());
        }
        return Err(rc);
    }
    Ok(())
}

unsafe fn delete_adapter_registration_in_registry(
    root_subkey: &str,
    adapter_name: &str,
) -> Result<(), DWORD> {
    if !is_allowed_async_root_key(root_subkey) || !is_valid_single_reg_segment(adapter_name) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let root_w = to_wide_z(root_subkey);
    let mut hroot_raw: HANDLE = null_mut();
    let rc_open = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        root_w.as_ptr(),
        0,
        KEY_READ_WRITE_ACCESS,
        &mut hroot_raw,
    );
    if rc_open == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if rc_open != ERROR_SUCCESS || hroot_raw.is_null() {
        return Err(if rc_open == ERROR_SUCCESS {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            rc_open
        });
    }
    let hroot = RegKeyGuard(hroot_raw);

    let adapter_w = to_wide_z(adapter_name);
    let mut hchild_raw: HANDLE = null_mut();
    let rc_child = RegOpenKeyExW(
        hroot.0,
        adapter_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut hchild_raw,
    );
    if rc_child == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if rc_child != ERROR_SUCCESS || hchild_raw.is_null() {
        return Err(if rc_child == ERROR_SUCCESS {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            rc_child
        });
    }
    let hchild = RegKeyGuard(hchild_raw);
    if !is_dns_registration_entry_key(hchild.0)? {
        return Err(ERROR_ACCESS_DENIED);
    }
    drop(hchild);

    let rc_del = RegDeleteKeyW(hroot.0, adapter_w.as_ptr());
    match rc_del {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(other),
    }
}

// ---------------------------------------------------------------------------
// Integration with existing guest-local DNS store (`local.rs`)
// ---------------------------------------------------------------------------

unsafe fn replace_a_rrset(fqdn: &str, ips: &[DWORD], ttl: DWORD) -> LONG {
    if ips.is_empty() {
        return delete_whole_rrset(fqdn, DNS_TYPE_A);
    }
    let mut owner_z = fqdn.as_bytes().to_vec();
    owner_z.push(0);

    let mut bufs: Vec<Vec<u8>> = Vec::with_capacity(ips.len());
    for &ip in ips {
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
        wr_hdr(
            buf.as_mut_ptr(),
            DnsRecordHeader {
                p_next: null_mut(),
                p_name: owner_z.as_mut_ptr(),
                w_type: DNS_TYPE_A,
                w_data_length: 4,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: ttl,
                dw_reserved: 0,
            },
        );
        wr_data_u32(buf.as_mut_ptr(), 0, ip);
        bufs.push(buf);
    }
    for i in 0..bufs.len().saturating_sub(1) {
        let next_ptr = bufs[i + 1].as_mut_ptr();
        let mut h = rd_hdr(bufs[i].as_ptr());
        h.p_next = next_ptr;
        wr_hdr(bufs[i].as_mut_ptr(), h);
    }

    local::replace_record_set(
        bufs[0].as_mut_ptr().cast(),
        0,
        null_mut(),
        null_mut(),
        null_mut(),
        DNS_CHARSET_UTF8,
    )
}

unsafe fn replace_aaaa_rrset(fqdn: &str, addrs: &[[u8; 16]], ttl: DWORD) -> LONG {
    if addrs.is_empty() {
        return delete_whole_rrset(fqdn, DNS_TYPE_AAAA);
    }
    let mut owner_z = fqdn.as_bytes().to_vec();
    owner_z.push(0);

    let mut bufs: Vec<Vec<u8>> = Vec::with_capacity(addrs.len());
    for addr in addrs {
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
        wr_hdr(
            buf.as_mut_ptr(),
            DnsRecordHeader {
                p_next: null_mut(),
                p_name: owner_z.as_mut_ptr(),
                w_type: DNS_TYPE_AAAA,
                w_data_length: 16,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: ttl,
                dw_reserved: 0,
            },
        );
        copy_nonoverlapping(addr.as_ptr(), buf.as_mut_ptr().add(DNS_RECORD_HEADER_SIZE), 16);
        bufs.push(buf);
    }
    for i in 0..bufs.len().saturating_sub(1) {
        let next_ptr = bufs[i + 1].as_mut_ptr();
        let mut h = rd_hdr(bufs[i].as_ptr());
        h.p_next = next_ptr;
        wr_hdr(bufs[i].as_mut_ptr(), h);
    }

    local::replace_record_set(
        bufs[0].as_mut_ptr().cast(),
        0,
        null_mut(),
        null_mut(),
        null_mut(),
        DNS_CHARSET_UTF8,
    )
}

unsafe fn replace_ptr_rrset(rev_name: &str, targets: &[String], ttl: DWORD) -> LONG {
    if targets.is_empty() {
        return delete_whole_rrset(rev_name, DNS_TYPE_PTR);
    }
    let mut owner_z = rev_name.as_bytes().to_vec();
    owner_z.push(0);
    let mut target_zs: Vec<Vec<u8>> = targets
        .iter()
        .map(|t| {
            let mut v = t.as_bytes().to_vec();
            v.push(0);
            v
        })
        .collect();

    let mut bufs: Vec<Vec<u8>> = Vec::with_capacity(target_zs.len());
    for tz in &mut target_zs {
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
        wr_hdr(
            buf.as_mut_ptr(),
            DnsRecordHeader {
                p_next: null_mut(),
                p_name: owner_z.as_mut_ptr(),
                w_type: DNS_TYPE_PTR,
                w_data_length: 8,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: ttl,
                dw_reserved: 0,
            },
        );
        wr_data_ptr(buf.as_mut_ptr(), 0, tz.as_mut_ptr());
        bufs.push(buf);
    }
    for i in 0..bufs.len().saturating_sub(1) {
        let next_ptr = bufs[i + 1].as_mut_ptr();
        let mut h = rd_hdr(bufs[i].as_ptr());
        h.p_next = next_ptr;
        wr_hdr(bufs[i].as_mut_ptr(), h);
    }

    local::replace_record_set(
        bufs[0].as_mut_ptr().cast(),
        0,
        null_mut(),
        null_mut(),
        null_mut(),
        DNS_CHARSET_UTF8,
    )
}

unsafe fn add_or_delete_single_a(fqdn: &str, ip4: DWORD, ttl: DWORD, add: bool) -> LONG {
    let mut owner_z = fqdn.as_bytes().to_vec();
    owner_z.push(0);
    let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
    wr_hdr(
        buf.as_mut_ptr(),
        DnsRecordHeader {
            p_next: null_mut(),
            p_name: owner_z.as_mut_ptr(),
            w_type: DNS_TYPE_A,
            w_data_length: 4,
            flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
            dw_ttl: ttl,
            dw_reserved: 0,
        },
    );
    wr_data_u32(buf.as_mut_ptr(), 0, ip4);

    if add {
        local::modify_records_in_set(
            buf.as_mut_ptr().cast(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    } else {
        local::modify_records_in_set(
            null_mut(),
            buf.as_mut_ptr().cast(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    }
}

unsafe fn add_or_delete_single_ptr(rev_name: &str, target: &str, ttl: DWORD, add: bool) -> LONG {
    let mut owner_z = rev_name.as_bytes().to_vec();
    owner_z.push(0);
    let mut target_z = target.as_bytes().to_vec();
    target_z.push(0);
    let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
    wr_hdr(
        buf.as_mut_ptr(),
        DnsRecordHeader {
            p_next: null_mut(),
            p_name: owner_z.as_mut_ptr(),
            w_type: DNS_TYPE_PTR,
            w_data_length: 8,
            flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
            dw_ttl: ttl,
            dw_reserved: 0,
        },
    );
    wr_data_ptr(buf.as_mut_ptr(), 0, target_z.as_mut_ptr());

    if add {
        local::modify_records_in_set(
            buf.as_mut_ptr().cast(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    } else {
        local::modify_records_in_set(
            null_mut(),
            buf.as_mut_ptr().cast(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    }
}

unsafe fn delete_whole_rrset(owner: &str, w_type: WORD) -> LONG {
    let mut owner_z = owner.as_bytes().to_vec();
    owner_z.push(0);
    let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
    wr_hdr(
        buf.as_mut_ptr(),
        DnsRecordHeader {
            p_next: null_mut(),
            p_name: owner_z.as_mut_ptr(),
            w_type,
            w_data_length: 0,
            flags: make_flags(0, 1, DNS_CHARSET_UTF8, 0, 0),
            dw_ttl: 0,
            dw_reserved: 0,
        },
    );
    local::replace_record_set(
        buf.as_mut_ptr().cast(),
        0,
        null_mut(),
        null_mut(),
        null_mut(),
        DNS_CHARSET_UTF8,
    )
}

unsafe fn query_local_ptr_targets(rev_name: &str) -> Vec<String> {
    let Some(list) = local::query_local_records(rev_name, DNS_TYPE_PTR) else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    if let Some(views) = checked_record_set(list) {
        for view in views {
            if view.header.w_type == DNS_TYPE_PTR && view.inline >= 8 {
                let target_ptr = rd_data_ptr(view.base, 0);
                if !target_ptr.is_null() {
                    if let Some(name) = read_str_charset(target_ptr, DNS_CHARSET_UTF8) {
                        if !name.is_empty() {
                            targets.push(name);
                        }
                    }
                }
            }
        }
    }
    DnsRecordListFree(list, DNS_FREE_RECORD_LIST);
    targets
}

unsafe fn cleanup_adapter_records(reg: &AdapterRegistration) {
    for fqdn in &reg.fqdns_a {
        let _ = delete_whole_rrset(fqdn, DNS_TYPE_A);
    }
    for fqdn in &reg.fqdns_aaaa {
        let _ = delete_whole_rrset(fqdn, DNS_TYPE_AAAA);
    }
    for (rev, target) in &reg.ptr_records {
        let _ = add_or_delete_single_ptr(rev, target, 0, false);
    }
}

// ---------------------------------------------------------------------------
// Pending status & guest service-notification dispatch (lock-free)
// ---------------------------------------------------------------------------

/// Writes `dwStatus` to a validated guest `REGISTER_HOST_STATUS` and signals
/// `hDoneEvent` (if non-null), with no internal locks held.
unsafe fn signal_register_status(p_status: *mut RegisterHostStatus, status: DWORD) {
    if p_status.is_null() {
        return;
    }
    if inaccessible(
        p_status as usize,
        std::mem::size_of::<RegisterHostStatus>(),
        true,
    )
    .is_some()
    {
        return;
    }
    let saved = last_error();
    let cur = read_unaligned(p_status);
    let updated = RegisterHostStatus {
        h_done_event: cur.h_done_event,
        dw_status: status,
        _pad: cur._pad,
    };
    write_unaligned(p_status, updated);
    if !cur.h_done_event.is_null() {
        let _ = SetEvent(cur.h_done_event);
    }
    set_last_error(saved);
}

/// Verifies that `service_name` names a real registered service in the guest
/// `advapi32` SCM. Called with no internal locks held.
unsafe fn verify_scm_service_exists(service_name: &str) -> Result<(), DWORD> {
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        let err = last_error();
        return Err(if err == ERROR_SUCCESS {
            ERROR_SERVICE_NOT_ACTIVE
        } else {
            err
        });
    }
    let name_w = to_wide_z(service_name);
    let h_svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_CONTROL_ACCESS);
    if h_svc.is_null() {
        let err = last_error();
        let _ = CloseServiceHandle(scm);
        return Err(if err == ERROR_SUCCESS {
            ERROR_SERVICE_DOES_NOT_EXIST
        } else {
            err
        });
    }
    let _ = CloseServiceHandle(h_svc);
    let _ = CloseServiceHandle(scm);
    Ok(())
}

/// Dispatches DNS parameter-change control codes to all currently subscribed
/// guest services through `advapi32` SCM with all internal locks dropped,
/// pruning stale subscribers whose SCM service no longer exists.
unsafe fn dispatch_service_notifications() {
    let snapshot: Vec<(String, String, DWORD, u64)> = {
        let st = service_notify_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.entries.is_empty() {
            return;
        }
        st.entries
            .iter()
            .map(|(k, v)| (k.clone(), v.service_name.clone(), v.control_code, v.generation))
            .collect()
    };

    let saved = last_error();
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        set_last_error(saved);
        return;
    }

    for (key, name, control_code, snap_gen) in snapshot {
        let entered = ACTIVE_NOTIFY_SERVICES.with(|set| set.borrow_mut().insert(key.clone()));
        if !entered {
            continue;
        }
        let _guard = ActiveNotifyGuard { key: key.clone() };
        let name_w = to_wide_z(&name);
        let h_svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_CONTROL_ACCESS);
        if !h_svc.is_null() {
            let mut st = SERVICE_STATUS::default();
            let _ = ControlService(h_svc, control_code, &mut st);
            let _ = CloseServiceHandle(h_svc);
        } else if last_error() == ERROR_SERVICE_DOES_NOT_EXIST {
            let mut st = service_notify_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st
                .entries
                .get(&key)
                .is_some_and(|cur| cur.generation == snap_gen)
            {
                let _ = st.remove_entry(&key);
            }
        }
    }

    let _ = CloseServiceHandle(scm);
    set_last_error(saved);
}

// ---------------------------------------------------------------------------
// 1. Legacy `DnsAsyncRegister*` family (5 exports)
// ---------------------------------------------------------------------------

fn is_async_still_active(snap_gen: u64) -> bool {
    let st = async_reg_sync()
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.phase == AsyncPhase::Running && st.generation == snap_gen
}

pub unsafe extern "win64" fn DnsAsyncRegisterInit(lpstr_root_reg_key: LPCSTR) -> DWORD {
    let saved = last_error();

    let raw_root = match read_opt_guest_str(lpstr_root_reg_key, StrKind::Ansi, MAX_REG_KEY_BYTES) {
        Ok(opt) => opt,
        Err(rc) => {
            set_last_error(saved);
            return rc;
        }
    };
    let root_key = match resolve_async_root_key(raw_root) {
        Ok(path) => path,
        Err(rc) => {
            set_last_error(saved);
            return rc;
        }
    };

    {
        let mut st = async_reg_sync()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.phase != AsyncPhase::Uninitialized {
            set_last_error(saved);
            return ERROR_INTERNAL_ERROR;
        }
        st.phase = AsyncPhase::Initializing;
    }
    let mut rollback = AsyncInitRollbackGuard { armed: true };

    // Read global W2K DDNS policy knobs from `HKLM\...\Tcpip\Parameters` read-only
    // (`0x7798639d..0x77986475`) without mutating `Tcpip\Parameters`.
    let mut allow_wan_updates = true;
    let mut register_ptrs = true;
    let mut default_ttl = DEFAULT_REGISTRATION_TTL;
    let tcpip_w = to_wide_z(TCPIP_PARAMS_KEY);
    let mut h_tcpip_raw: HANDLE = null_mut();
    let rc_tcpip = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        tcpip_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut h_tcpip_raw,
    );
    if rc_tcpip == ERROR_SUCCESS {
        if h_tcpip_raw.is_null() {
            set_last_error(saved);
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let h_tcpip = RegKeyGuard(h_tcpip_raw);
        match reg_read_dword_checked(h_tcpip.0, "DisableDynamicUpdate") {
            Ok(Some(v)) if v != 0 => {
                set_last_error(saved);
                return ERROR_INVALID_OPERATION;
            }
            Ok(_) => {}
            Err(rc) => {
                set_last_error(saved);
                return rc;
            }
        }
        match reg_read_dword_checked(h_tcpip.0, "DisableWanDynamicUpdate") {
            Ok(v) => allow_wan_updates = v.map_or(true, |x| x == 0),
            Err(rc) => {
                set_last_error(saved);
                return rc;
            }
        }
        match reg_read_dword_checked(h_tcpip.0, "DisableReverseAddressRegistrations") {
            Ok(v) => register_ptrs = v.map_or(true, |x| x == 0),
            Err(rc) => {
                set_last_error(saved);
                return rc;
            }
        }
        match reg_read_dword_checked(h_tcpip.0, "DefaultRegistrationTTL") {
            Ok(v) => default_ttl = v.unwrap_or(DEFAULT_REGISTRATION_TTL),
            Err(rc) => {
                set_last_error(saved);
                return rc;
            }
        }
    } else if rc_tcpip != ERROR_FILE_NOT_FOUND {
        set_last_error(saved);
        return rc_tcpip;
    }

    // Open/create the constrained DNS registration root key under HKLM.
    let root_w = to_wide_z(&root_key);
    let mut class_w = to_wide_z(CLASS_DYNDNS_ROOT);
    let mut h_root_raw: HANDLE = null_mut();
    let mut disp: u32 = 0;
    let rc_root = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        root_w.as_ptr(),
        0,
        class_w.as_mut_ptr(),
        0,
        KEY_READ_WRITE_ACCESS,
        null_mut(),
        &mut h_root_raw,
        &mut disp,
    );
    if rc_root != ERROR_SUCCESS || h_root_raw.is_null() {
        set_last_error(saved);
        return if rc_root == ERROR_SUCCESS {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            rc_root
        };
    }
    let h_root = RegKeyGuard(h_root_raw);
    if disp == REG_OPENED_EXISTING_KEY {
        match reg_read_dword_checked(h_root.0, "RegisteredSinceBoot") {
            Ok(Some(_)) => {
                // Never treat an existing leaf adapter registration entry as a root key.
                set_last_error(saved);
                return ERROR_ACCESS_DENIED;
            }
            Ok(None) => {}
            Err(rc) => {
                set_last_error(saved);
                return rc;
            }
        }
    }
    drop(h_root);

    if let Err(rc) = reset_adapters_in_registry(&root_key) {
        set_last_error(saved);
        return rc;
    }

    let sync = async_reg_sync();
    let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
    rollback.armed = false;
    st.phase = AsyncPhase::Running;
    st.generation = st.generation.wrapping_add(1);
    st.root_reg_key = root_key;
    st.allow_wan_updates = allow_wan_updates;
    st.register_ptrs = register_ptrs;
    st.default_ttl = default_ttl;
    st.adapters.clear();
    st.total_bytes = 0;
    st.total_ptrs = 0;
    st.reserved_new_adapters = 0;
    st.reserved_bytes = 0;
    st.reserved_ptrs = 0;
    sync.cvar.notify_all();
    drop(st);

    set_last_error(saved);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DnsAsyncRegisterTerm() -> DWORD {
    let sync = async_reg_sync();
    let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.phase != AsyncPhase::Running {
        return ERROR_INTERNAL_ERROR;
    }
    st.phase = AsyncPhase::Terminating;
    let me = std::thread::current().id();
    while st
        .active_by_thread
        .iter()
        .any(|(&tid, &cnt)| tid != me && cnt > 0)
    {
        st = sync.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    st.generation = st.generation.wrapping_add(1);
    st.root_reg_key.clear();
    st.adapters.clear();
    st.total_bytes = 0;
    st.total_ptrs = 0;
    st.phase = AsyncPhase::Uninitialized;
    sync.cvar.notify_all();
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
unsafe fn async_register_host_addrs_impl(
    lpstr_adapter_name: *const u8,
    lpstr_host_name: *const u8,
    p_host_addrs: *const RegisterHostEntry,
    dw_host_addr_count: DWORD,
    pip_dns_server_list: *const DWORD,
    dw_dns_server_count: DWORD,
    lpstr_domain_name: *const u8,
    p_register_status: *mut RegisterHostStatus,
    dw_ttl: DWORD,
    dw_flags: DWORD,
    kind: StrKind,
) -> DWORD {
    let saved = last_error();

    // Validate optional status output struct span before any mutations.
    if !p_register_status.is_null()
        && inaccessible(
            p_register_status as usize,
            std::mem::size_of::<RegisterHostStatus>(),
            true,
        )
        .is_some()
    {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Must be initialized and not shutting down (`0x77986949..0x77986998`).
    let me = std::thread::current().id();
    let (snap_gen, root_reg_key, allow_wan_updates, register_ptrs, default_ttl) = {
        let mut st = async_reg_sync()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.phase != AsyncPhase::Running {
            set_last_error(saved);
            return ERROR_SERVICE_NOT_ACTIVE;
        }
        *st.active_by_thread.entry(me).or_insert(0) += 1;
        (
            st.generation,
            st.root_reg_key.clone(),
            st.allow_wan_updates,
            st.register_ptrs,
            st.default_ttl,
        )
    };
    let in_flight_guard = AsyncInFlightGuard {
        tid: me,
        active: true,
    };

    let is_remove = (dw_flags & DYNDNS_REG_DEREGISTER) != 0;

    // Safely snapshot caller strings at any alignment.
    let Ok(adapter_opt) =
        read_opt_guest_str(lpstr_adapter_name, kind, MAX_ADAPTER_NAME_CHARS + 1)
    else {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(host_opt) = read_opt_guest_str(lpstr_host_name, kind, DNS_MAX_NAME_LENGTH + 1) else {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(domain_opt) = read_opt_guest_str(lpstr_domain_name, kind, DNS_MAX_NAME_LENGTH + 1)
    else {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    };

    // Reason 1 (`0x779869ac`): non-empty valid single-segment adapter name required.
    let Some(adapter_name) = adapter_opt.filter(|s| is_valid_single_reg_segment(s)) else {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    };
    let adapter_key = adapter_name.to_ascii_lowercase();

    // Empty domain string normalizes to None (`0x7798699e..0x779869ac`).
    let caller_domain = domain_opt.filter(|s| !s.is_empty());

    // Reason 2 (`0x779869bf`): non-empty host name required when not removing.
    let host_name = host_opt.filter(|s| !s.is_empty());
    if !is_remove && host_name.is_none() {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Reason 3 (`0x779869e6`): validate and privately snapshot `pHostAddrs`.
    let addr_count = dw_host_addr_count as usize;
    if addr_count > MAX_HOST_ADDR_COUNT {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }
    let mut entries = Vec::with_capacity(addr_count);
    if addr_count > 0 {
        if p_host_addrs.is_null() {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
        let Some(total_bytes) = addr_count.checked_mul(std::mem::size_of::<RegisterHostEntry>())
        else {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        };
        if inaccessible(p_host_addrs as usize, total_bytes, false).is_some() {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
        let base = p_host_addrs.cast::<u8>();
        for i in 0..addr_count {
            let entry_ptr = base.add(i * std::mem::size_of::<RegisterHostEntry>());
            let raw = read_unaligned(entry_ptr.cast::<RegisterHostEntry>());
            let mut raw_addr = [0u8; 16];
            raw_addr[..8].copy_from_slice(&raw.addr[0].to_ne_bytes());
            raw_addr[8..16].copy_from_slice(&raw.addr[1].to_ne_bytes());
            entries.push(OwnedHostEntry {
                raw_addr,
                options: raw.dw_options,
            });
        }
    }

    // Reason 4 (`0x77986a07`): validate and privately snapshot `pipDnsServerList`.
    let srv_count = dw_dns_server_count as usize;
    if srv_count > MAX_DNS_SERVER_COUNT {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }
    let mut dns_servers = Vec::with_capacity(srv_count);
    if srv_count > 0 {
        if pip_dns_server_list.is_null() {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
        let Some(total_bytes) = srv_count.checked_mul(std::mem::size_of::<DWORD>()) else {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        };
        if inaccessible(pip_dns_server_list as usize, total_bytes, false).is_some() {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
        for i in 0..srv_count {
            dns_servers.push(read_unaligned(pip_dns_server_list.add(i)));
        }
    }

    // No DNS servers configured on a non-remove call (`0x77986a28..0x77986a55`).
    if srv_count == 0 && !is_remove {
        in_flight_guard.finish();
        signal_register_status(p_register_status, ERROR_SUCCESS);
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // WAN adapter updates disabled (`0x77986a5a..0x77986a8c`).
    if (dw_flags & DYNDNS_REG_RAS) != 0 && !allow_wan_updates {
        in_flight_guard.finish();
        signal_register_status(p_register_status, ERROR_SUCCESS);
        set_last_error(saved);
        return ERROR_SUCCESS;
    }

    // Per-adapter policy integration with `policy107.rs` (`0x77986ad9..0x77986b93`).
    let adapter_w = to_wide_z(&adapter_name);
    if DnsIsDynamicRegistrationEnabled(adapter_w.as_ptr()) == FALSE {
        if !is_async_still_active(snap_gen) {
            set_last_error(saved);
            return ERROR_SERVICE_NOT_ACTIVE;
        }
        if let Err(reg_err) = delete_adapter_registration_in_registry(&root_reg_key, &adapter_name)
        {
            in_flight_guard.finish();
            signal_register_status(p_register_status, reg_err);
            set_last_error(saved);
            return reg_err;
        }
        let prev = {
            let mut st = async_reg_sync()
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st.phase == AsyncPhase::Running && st.generation == snap_gen {
                st.remove_adapter(&adapter_key)
            } else {
                None
            }
        };
        if let Some(old) = prev {
            cleanup_adapter_records(&old);
        }
        in_flight_guard.finish();
        signal_register_status(p_register_status, ERROR_SUCCESS);
        set_last_error(saved);
        return ERROR_SUCCESS;
    }

    let register_adapter_domain =
        DnsIsAdapterDomainNameRegistrationEnabled(adapter_w.as_ptr()) != FALSE;
    let max_addrs = DnsGetMaxNumberOfAddressesToRegister(adapter_w.as_ptr()) as usize;
    if entries.len() > max_addrs {
        entries.truncate(max_addrs);
    }

    // Deregistration path (`dwFlags & 0x20`, `0x77986b9d`).
    if is_remove {
        if !is_async_still_active(snap_gen) {
            set_last_error(saved);
            return ERROR_SERVICE_NOT_ACTIVE;
        }
        if let Err(reg_err) = delete_adapter_registration_in_registry(&root_reg_key, &adapter_name)
        {
            in_flight_guard.finish();
            signal_register_status(p_register_status, reg_err);
            set_last_error(saved);
            return reg_err;
        }
        let prev = {
            let mut st = async_reg_sync()
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st.phase == AsyncPhase::Running && st.generation == snap_gen {
                st.remove_adapter(&adapter_key)
            } else {
                None
            }
        };
        if let Some(old) = prev {
            cleanup_adapter_records(&old);
        }
        in_flight_guard.finish();
        signal_register_status(p_register_status, ERROR_SUCCESS);
        set_last_error(saved);
        return ERROR_SUCCESS;
    }

    // Zero effective addresses after policy clamp (`0x77986b74..0x77986b93`).
    if entries.is_empty() {
        in_flight_guard.finish();
        signal_register_status(p_register_status, ERROR_SUCCESS);
        set_last_error(saved);
        return ERROR_SUCCESS;
    }

    // Reason 5 (`0x77986bc3..0x77986bcd`): first host address must be non-zero.
    if entries[0].is_zero_for_options() {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    let host = host_name.unwrap();

    // Resolve primary domain via `dns98::DnsGetPrimaryDomainName_UTF8` (`0x77986bd3`).
    let primary_domain = {
        let ptr = DnsGetPrimaryDomainName_UTF8();
        if ptr.is_null() {
            None
        } else {
            let s = read_str_charset(ptr.cast(), DNS_CHARSET_UTF8).filter(|v| !v.is_empty());
            DnsFree(ptr.cast(), DNS_FREE_FLAT);
            s
        }
    };

    // Reason 6 (`0x77986be2..0x77986bf8`): require at least one domain source.
    if caller_domain.is_none() && primary_domain.is_none() {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Adapter-specific domain is only used when adapter-domain registration is enabled.
    let eff_adapter_domain = if register_adapter_domain {
        caller_domain
    } else {
        None
    };
    let mut eff_primary_domain = primary_domain;

    // Deduplicate identical adapter and primary domains (`0x77986c0e..0x77986c2b`).
    if let (Some(ad), Some(pd)) = (eff_adapter_domain.as_ref(), eff_primary_domain.as_ref()) {
        if normalize_dns_label(ad) == normalize_dns_label(pd) {
            eff_primary_domain = None;
        }
    }
    if eff_adapter_domain.is_none() && eff_primary_domain.is_none() {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Build and validate target FQDNs.
    let adapter_fqdn = eff_adapter_domain.as_deref().map(|d| build_fqdn(&host, d));
    let primary_fqdn = eff_primary_domain.as_deref().map(|d| build_fqdn(&host, d));
    if let Some(ref fqdn) = adapter_fqdn {
        if let Err(rc) = validate_fqdn(fqdn) {
            set_last_error(saved);
            return rc as DWORD;
        }
    }
    if let Some(ref fqdn) = primary_fqdn {
        if let Err(rc) = validate_fqdn(fqdn) {
            set_last_error(saved);
            return rc as DWORD;
        }
    }

    let eff_ttl = if dw_ttl == 0 || dw_ttl == u32::MAX {
        default_ttl
    } else {
        dw_ttl
    };

    // Partition entries into non-zero IPv4 (`REGISTER_HOST_A`) and IPv6 (`REGISTER_HOST_AAAA`).
    let mut v4_ips: Vec<DWORD> = Vec::new();
    let mut v6_addrs: Vec<[u8; 16]> = Vec::new();
    for entry in &entries {
        if (entry.options & REGISTER_HOST_A) != 0 {
            let ip = entry.ip4();
            if ip != 0 && !v4_ips.contains(&ip) {
                v4_ips.push(ip);
            }
        }
        if (entry.options & REGISTER_HOST_AAAA) != 0
            && entry.raw_addr.iter().any(|&b| b != 0)
            && !v6_addrs.contains(&entry.raw_addr)
        {
            v6_addrs.push(entry.raw_addr);
        }
    }

    // Compute upper-bound aggregate memory footprint (tracked state + registry payload)
    // and reserve capacity atomically before mutating DNS records or HKLM.
    let reg_payload_bytes = host
        .len()
        .saturating_add(eff_adapter_domain.as_deref().map_or(0, str::len))
        .saturating_add(eff_primary_domain.as_deref().map_or(0, str::len))
        .saturating_add(entries.len().saturating_mul(std::mem::size_of::<RegisterHostEntry>()))
        .saturating_add(dns_servers.len().saturating_mul(std::mem::size_of::<DWORD>()));

    let mut projected_fqdn_bytes: usize = 0;
    if !v4_ips.is_empty() {
        if let Some(ref fqdn) = adapter_fqdn {
            projected_fqdn_bytes = projected_fqdn_bytes.saturating_add(fqdn.len());
        }
        if let Some(ref fqdn) = primary_fqdn {
            projected_fqdn_bytes = projected_fqdn_bytes.saturating_add(fqdn.len());
        }
    }
    if !v6_addrs.is_empty() {
        if let Some(ref fqdn) = adapter_fqdn {
            projected_fqdn_bytes = projected_fqdn_bytes.saturating_add(fqdn.len());
        }
        if let Some(ref fqdn) = primary_fqdn {
            projected_fqdn_bytes = projected_fqdn_bytes.saturating_add(fqdn.len());
        }
    }
    let mut projected_ptrs: usize = 0;
    let mut projected_ptr_bytes: usize = 0;
    if register_ptrs && !v4_ips.is_empty() {
        let mut target_count: usize = 0;
        let mut target_bytes: usize = 0;
        if let Some(ref fqdn) = adapter_fqdn {
            target_count += 1;
            target_bytes = target_bytes.saturating_add(fqdn.len());
        }
        if let Some(ref fqdn) = primary_fqdn {
            target_count += 1;
            target_bytes = target_bytes.saturating_add(fqdn.len());
        }
        projected_ptrs = v4_ips.len().saturating_mul(target_count);
        for &ip in &v4_ips {
            let rev_len = ipv4_reverse_name(ip).len();
            projected_ptr_bytes = projected_ptr_bytes
                .saturating_add(rev_len.saturating_mul(target_count))
                .saturating_add(target_bytes);
        }
    }
    let projected_bytes = std::mem::size_of::<AdapterRegistration>()
        .saturating_add(adapter_key.len())
        .saturating_add(reg_payload_bytes)
        .saturating_add(projected_fqdn_bytes)
        .saturating_add(projected_ptr_bytes);

    let (prev, mut budget_guard) = {
        let mut st = async_reg_sync()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.phase != AsyncPhase::Running || st.generation != snap_gen {
            set_last_error(saved);
            return ERROR_SERVICE_NOT_ACTIVE;
        }
        let (old_present, old_bytes, old_ptrs) = match st.adapters.get(&adapter_key) {
            Some(old) => (1usize, old.accounted_bytes, old.ptr_records.len()),
            None => (0usize, 0usize, 0usize),
        };
        let next_adapters = st
            .adapters
            .len()
            .saturating_sub(old_present)
            .saturating_add(st.reserved_new_adapters)
            .saturating_add(1);
        let next_bytes = st
            .total_bytes
            .saturating_sub(old_bytes)
            .saturating_add(st.reserved_bytes)
            .saturating_add(projected_bytes);
        let next_ptrs = st
            .total_ptrs
            .saturating_sub(old_ptrs)
            .saturating_add(st.reserved_ptrs)
            .saturating_add(projected_ptrs);
        if next_adapters > MAX_TRACKED_ADAPTERS
            || next_bytes > MAX_ASYNC_STATE_BYTES
            || next_ptrs > MAX_TOTAL_TRACKED_PTR_RECORDS
        {
            set_last_error(saved);
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let prev = st.remove_adapter(&adapter_key);
        st.reserved_new_adapters = st.reserved_new_adapters.saturating_add(1);
        st.reserved_bytes = st.reserved_bytes.saturating_add(projected_bytes);
        st.reserved_ptrs = st.reserved_ptrs.saturating_add(projected_ptrs);
        (
            prev,
            AsyncBudgetGuard {
                adapters: 1,
                bytes: projected_bytes,
                ptrs: projected_ptrs,
                armed: true,
            },
        )
    };
    if let Some(old) = prev {
        cleanup_adapter_records(&old);
    }

    let mut new_reg = AdapterRegistration::default();
    let mut registered_flags: DWORD = 0;
    let mut final_status: LONG = ERROR_SUCCESS as LONG;

    let mut register_domain_records = |fqdn: &str, flag_bit: DWORD| {
        let mut ok_any = false;
        if !v4_ips.is_empty() {
            let rc = replace_a_rrset(fqdn, &v4_ips, eff_ttl);
            if rc == ERROR_SUCCESS as LONG {
                new_reg.fqdns_a.push(fqdn.to_owned());
                ok_any = true;
            } else if final_status == ERROR_SUCCESS as LONG {
                final_status = rc;
            }
        }
        if !v6_addrs.is_empty() {
            let rc = replace_aaaa_rrset(fqdn, &v6_addrs, eff_ttl);
            if rc == ERROR_SUCCESS as LONG {
                new_reg.fqdns_aaaa.push(fqdn.to_owned());
                ok_any = true;
            } else if final_status == ERROR_SUCCESS as LONG {
                final_status = rc;
            }
        }
        if ok_any {
            registered_flags |= flag_bit;
        }
    };

    if let Some(ref fqdn) = adapter_fqdn {
        register_domain_records(fqdn, REG_FLAG_FWD);
    }
    if let Some(ref fqdn) = primary_fqdn {
        register_domain_records(fqdn, REG_FLAG_PRI);
    }

    // Register PTR records for each registered IPv4 address (`_ReplacePTRRecordsForUpdateEntry`).
    if register_ptrs && !v4_ips.is_empty() {
        let mut ptr_targets = Vec::new();
        if let Some(ref fqdn) = adapter_fqdn {
            ptr_targets.push(fqdn.clone());
        }
        if let Some(ref fqdn) = primary_fqdn {
            ptr_targets.push(fqdn.clone());
        }
        for &ip in &v4_ips {
            let rev = ipv4_reverse_name(ip);
            let rc = replace_ptr_rrset(&rev, &ptr_targets, eff_ttl);
            if rc == ERROR_SUCCESS as LONG {
                registered_flags |= REG_FLAG_PTR;
                for target in &ptr_targets {
                    new_reg.ptr_records.push((rev.clone(), target.clone()));
                }
            } else if final_status == ERROR_SUCCESS as LONG {
                final_status = rc;
            }
        }
    }

    // Abort cleanly before persisting to HKLM if shutdown started mid-call.
    if !is_async_still_active(snap_gen) {
        cleanup_adapter_records(&new_reg);
        drop(budget_guard);
        in_flight_guard.finish();
        set_last_error(saved);
        return ERROR_SERVICE_NOT_ACTIVE;
    }

    // Persist W2K adapter registration snapshot in constrained guest HKLM cache,
    // propagating any registry error and rolling back DNS records on failure.
    if let Err(reg_err) = write_adapter_registration_to_registry(
        &root_reg_key,
        &adapter_name,
        &host,
        eff_adapter_domain.as_deref(),
        eff_primary_domain.as_deref(),
        &entries,
        &dns_servers,
        eff_ttl,
        registered_flags,
    ) {
        cleanup_adapter_records(&new_reg);
        drop(budget_guard);
        in_flight_guard.finish();
        signal_register_status(p_register_status, reg_err);
        set_last_error(saved);
        return reg_err;
    }

    new_reg.accounted_bytes = new_reg.compute_bytes(adapter_key.len(), reg_payload_bytes);

    // Commit live adapter registration only if not terminated mid-call.
    let (committed, displaced) = {
        let mut st = async_reg_sync()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        budget_guard.release_locked(&mut st);
        if st.phase == AsyncPhase::Running && st.generation == snap_gen {
            let displaced = st.insert_adapter(adapter_key, new_reg.clone());
            (true, displaced)
        } else {
            (false, None)
        }
    };
    if let Some(old) = displaced {
        for fqdn in &old.fqdns_a {
            if !new_reg.fqdns_a.iter().any(|cur| cur.eq_ignore_ascii_case(fqdn)) {
                let _ = delete_whole_rrset(fqdn, DNS_TYPE_A);
            }
        }
        for fqdn in &old.fqdns_aaaa {
            if !new_reg.fqdns_aaaa.iter().any(|cur| cur.eq_ignore_ascii_case(fqdn)) {
                let _ = delete_whole_rrset(fqdn, DNS_TYPE_AAAA);
            }
        }
        for (rev, target) in &old.ptr_records {
            if !new_reg.ptr_records.iter().any(|(r, t)| {
                r.eq_ignore_ascii_case(rev) && t.eq_ignore_ascii_case(target)
            }) {
                let _ = add_or_delete_single_ptr(rev, target, 0, false);
            }
        }
    }
    if !committed {
        cleanup_adapter_records(&new_reg);
        let _ = delete_adapter_registration_in_registry(&root_reg_key, &adapter_name);
        in_flight_guard.finish();
        set_last_error(saved);
        return ERROR_SERVICE_NOT_ACTIVE;
    }

    // Release in-flight guard BEFORE signaling status or invoking guest SCM
    // handlers so re-entrant `DnsAsyncRegisterTerm` / `HostAddrs` cannot deadlock
    // and concurrent `Term` is guaranteed not to observe post-Term mutations.
    in_flight_guard.finish();

    // Signal pending status with all locks released, then deliver guest service
    // PnP notifications only while the subsystem remains active.
    signal_register_status(p_register_status, final_status as DWORD);
    if is_async_still_active(snap_gen) {
        dispatch_service_notifications();
    }

    set_last_error(saved);
    ERROR_SUCCESS
}

// Arguments 9 and 10 are separate Win64 stack slots. Consume the full
// TTL slot so Darwin ARM64 does not read flags from the TTL's upper half.
pub unsafe extern "win64" fn DnsAsyncRegisterHostAddrs_A(
    lpstr_adapter_name: LPCSTR,
    lpstr_host_name: LPCSTR,
    p_host_addrs: *const RegisterHostEntry,
    dw_host_addr_count: DWORD,
    pip_dns_server_list: *const DWORD,
    dw_dns_server_count: DWORD,
    lpstr_domain_name: LPCSTR,
    p_register_status: *mut RegisterHostStatus,
    dw_ttl_slot: u64,
    dw_flags: DWORD,
) -> DWORD {
    async_register_host_addrs_impl(
        lpstr_adapter_name,
        lpstr_host_name,
        p_host_addrs,
        dw_host_addr_count,
        pip_dns_server_list,
        dw_dns_server_count,
        lpstr_domain_name,
        p_register_status,
        dw_ttl_slot as DWORD,
        dw_flags,
        StrKind::Ansi,
    )
}

pub unsafe extern "win64" fn DnsAsyncRegisterHostAddrs_UTF8(
    lpstr_adapter_name: LPCSTR,
    lpstr_host_name: LPCSTR,
    p_host_addrs: *const RegisterHostEntry,
    dw_host_addr_count: DWORD,
    pip_dns_server_list: *const DWORD,
    dw_dns_server_count: DWORD,
    lpstr_domain_name: LPCSTR,
    p_register_status: *mut RegisterHostStatus,
    dw_ttl_slot: u64,
    dw_flags: DWORD,
) -> DWORD {
    async_register_host_addrs_impl(
        lpstr_adapter_name,
        lpstr_host_name,
        p_host_addrs,
        dw_host_addr_count,
        pip_dns_server_list,
        dw_dns_server_count,
        lpstr_domain_name,
        p_register_status,
        dw_ttl_slot as DWORD,
        dw_flags,
        StrKind::Utf8,
    )
}

pub unsafe extern "win64" fn DnsAsyncRegisterHostAddrs_W(
    lpstr_adapter_name: LPCWSTR,
    lpstr_host_name: LPCWSTR,
    p_host_addrs: *const RegisterHostEntry,
    dw_host_addr_count: DWORD,
    pip_dns_server_list: *const DWORD,
    dw_dns_server_count: DWORD,
    lpstr_domain_name: LPCWSTR,
    p_register_status: *mut RegisterHostStatus,
    dw_ttl_slot: u64,
    dw_flags: DWORD,
) -> DWORD {
    async_register_host_addrs_impl(
        lpstr_adapter_name.cast(),
        lpstr_host_name.cast(),
        p_host_addrs,
        dw_host_addr_count,
        pip_dns_server_list,
        dw_dns_server_count,
        lpstr_domain_name.cast(),
        p_register_status,
        dw_ttl_slot as DWORD,
        dw_flags,
        StrKind::Wide,
    )
}

// ---------------------------------------------------------------------------
// 2. Legacy `DnsDhcpSrvRegister*` family (3 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsDhcpSrvRegisterInit() -> DWORD {
    let sync = dhcp_srv_sync();
    let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
    let me = std::thread::current().id();
    loop {
        if st.active_terminators == 0 && st.initialized && !st.stop_notify {
            return ERROR_SUCCESS;
        }
        let other_active = st
            .active_by_thread
            .iter()
            .any(|(&tid, &cnt)| tid != me && cnt > 0);
        if st.active_terminators > 0 || other_active {
            st = sync.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        st.initialized = true;
        st.stop_notify = false;
        st.generation = st.generation.wrapping_add(1);
        sync.cvar.notify_all();
        return ERROR_SUCCESS;
    }
}

pub unsafe extern "win64" fn DnsDhcpSrvRegisterTerm() -> DWORD {
    let sync = dhcp_srv_sync();
    let me = std::thread::current().id();
    {
        let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_terminators = st.active_terminators.saturating_add(1);
        st.stop_notify = true;
        st.initialized = false;
        st.generation = st.generation.wrapping_add(1);
    }
    let _term_guard = DhcpTermGuard;
    let mut st = sync.state.lock().unwrap_or_else(|e| e.into_inner());
    while st
        .active_by_thread
        .iter()
        .any(|(&tid, &cnt)| tid != me && cnt > 0)
    {
        st = sync.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DnsDhcpSrvRegisterHostName_W(
    host_addr: *const RegisterHostEntry,
    pwsz_name: LPCWSTR,
    dw_ttl: DWORD,
    dw_flags: DWORD,
    pfn_dhcp_callback: LPVOID,
    pv_data: LPVOID,
    pip_dns_server_list: *const DWORD,
    dw_dns_server_count: DWORD,
) -> DWORD {
    let saved = last_error();

    // Validate `HostAddr` (passed by hidden pointer on Win64 for by-value struct > 8 bytes).
    if host_addr.is_null()
        || inaccessible(host_addr as usize, REGISTER_HOST_ENTRY_MIN_READ, false).is_some()
    {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }
    let addr_bytes_ptr = host_addr.cast::<u8>();
    let ip4 = read_unaligned(addr_bytes_ptr.cast::<DWORD>());
    let host_options = read_unaligned(addr_bytes_ptr.add(16).cast::<DWORD>());

    // Validate flags (`0x77990497..0x779904ee`).
    let is_delete = (dw_flags & DYNDNS_DELETE_ENTRY) != 0;
    let is_add = (dw_flags & DYNDNS_ADD_ENTRY) != 0;
    let do_forward = (dw_flags & DYNDNS_REG_FWD) != 0;
    if is_add == is_delete || (host_options & REGISTER_HOST_PTR) == 0 {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Snapshot optional `pwszName` safely at any alignment.
    let Ok(name_opt) = read_opt_guest_str(
        pwsz_name.cast(),
        StrKind::Wide,
        DNS_MAX_NAME_LENGTH + 1,
    ) else {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    };
    let host_name = name_opt.filter(|s| !s.is_empty());
    if !is_delete && host_name.is_none() {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Snapshot optional DNS server list safely at any alignment.
    let srv_count = dw_dns_server_count as usize;
    if srv_count > MAX_DNS_SERVER_COUNT {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }
    if srv_count > 0 {
        if pip_dns_server_list.is_null() {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
        let Some(total_bytes) = srv_count.checked_mul(std::mem::size_of::<DWORD>()) else {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        };
        if inaccessible(pip_dns_server_list as usize, total_bytes, false).is_some() {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
    }

    // Validate optional guest callback address before accepting work.
    let cb_addr = pfn_dhcp_callback as usize;
    if cb_addr != 0 && !valid_callback(cb_addr) {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER;
    }

    // Check lifecycle & queue capacity under lock, then drop lock before mutating
    // DNS records or invoking the callback.
    let me = std::thread::current().id();
    let snap_gen = {
        let mut st = dhcp_srv_sync()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !st.initialized || st.stop_notify || st.active_terminators > 0 {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER;
        }
        if st.in_flight >= MAX_DHCP_QUEUE_COUNT {
            set_last_error(saved);
            return DNS_ERROR_TRY_AGAIN_LATER;
        }
        st.in_flight = st.in_flight.saturating_add(1);
        *st.active_by_thread.entry(me).or_insert(0) += 1;
        st.generation
    };
    let _in_flight_guard = DhcpInFlightGuard { tid: me };

    let rev_name = ipv4_reverse_name(ip4);
    let eff_ttl = if dw_ttl == 0 {
        DEFAULT_REGISTRATION_TTL
    } else {
        dw_ttl
    };

    let (fwd_status, ptr_status) = if is_add {
        let name = host_name.as_deref().unwrap();
        let fwd_rc = if do_forward {
            replace_a_rrset(name, &[ip4], eff_ttl)
        } else {
            ERROR_SUCCESS as LONG
        };
        let ptr_rc = add_or_delete_single_ptr(&rev_name, name, eff_ttl, true);
        (fwd_rc, ptr_rc)
    } else {
        // Delete path (`_DynDnsDeleteEntry@36`, `0x7798ff52..0x779901a0`).
        let mut fwd_rc: LONG = ERROR_SUCCESS as LONG;
        if do_forward {
            if let Some(ref name) = host_name {
                fwd_rc = add_or_delete_single_a(name, ip4, eff_ttl, false);
            } else {
                let targets = query_local_ptr_targets(&rev_name);
                for target in &targets {
                    let rc = add_or_delete_single_a(target, ip4, eff_ttl, false);
                    if rc != ERROR_SUCCESS as LONG && fwd_rc == ERROR_SUCCESS as LONG {
                        fwd_rc = rc;
                    }
                }
            }
        }
        let ptr_rc = if let Some(ref name) = host_name {
            add_or_delete_single_ptr(&rev_name, name, eff_ttl, false)
        } else {
            delete_whole_rrset(&rev_name, DNS_TYPE_PTR)
        };
        (fwd_rc, ptr_rc)
    };

    // Exact Win2000 callback result mapping (`0x779908ef..0x77990a5a`):
    // 0 = both succeeded, 1 = PTR ok / FWD failed, 0xFFFFFFFF = PTR failed.
    let cb_status: DWORD = if ptr_status != ERROR_SUCCESS as LONG {
        DNSSRV_FAILED
    } else if fwd_status != ERROR_SUCCESS as LONG {
        DNSSRV_FWD_FAILED
    } else {
        DNSSRV_SUCCESS
    };

    let allow_callback = {
        let st = dhcp_srv_sync()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.initialized && !st.stop_notify && st.generation == snap_gen
    };
    if allow_callback && cb_addr != 0 && valid_callback(cb_addr) {
        crate::call_guest8(cb_addr, cb_status as u64, pv_data as u64, 0, 0, 0, 0, 0, 0);
    }

    set_last_error(saved);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// 3. Legacy `DnsServiceNotification*` family (6 exports)
// ---------------------------------------------------------------------------

unsafe fn service_notification_register_impl(
    psz_service_name: *const u8,
    dw_control_code: DWORD,
    kind: StrKind,
) -> LONG {
    let saved = last_error();
    let name_opt = match read_opt_guest_str(psz_service_name, kind, MAX_SERVICE_NAME_CHARS + 1) {
        Ok(opt) => opt,
        Err(rc) => {
            set_last_error(saved);
            return rc as LONG;
        }
    };
    // Exact Win2000 behavior (`0x7798cbe2`, `0x7798cb65`, `0x7798cb95`): NULL -> NO_ERROR.
    let Some(service_name) = name_opt else {
        set_last_error(saved);
        return ERROR_SUCCESS as LONG;
    };
    if !is_valid_service_name(&service_name) || dw_control_code == 0 || dw_control_code > 255 {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER as LONG;
    }

    // Validate that the subscriber is a real registered service in guest SCM
    // before acquiring our internal state lock.
    if let Err(rc) = verify_scm_service_exists(&service_name) {
        set_last_error(saved);
        return rc as LONG;
    }

    let key = service_name.to_ascii_lowercase();
    let new_bytes = ServiceNotifyState::entry_bytes(key.len(), service_name.len());
    let mut st = service_notify_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let old_bytes = st.entries.get(&key).map_or(0, |e| e.accounted_bytes);
    let is_new = old_bytes == 0 && !st.entries.contains_key(&key);
    let next_bytes = st
        .total_bytes
        .saturating_sub(old_bytes)
        .saturating_add(new_bytes);
    if (is_new && st.entries.len() >= MAX_SERVICE_NOTIFICATIONS)
        || next_bytes > MAX_SERVICE_NOTIFY_BYTES
    {
        set_last_error(saved);
        return ERROR_NOT_ENOUGH_MEMORY as LONG;
    }
    st.next_generation = st.next_generation.wrapping_add(1);
    let entry_gen = st.next_generation;
    st.total_bytes = next_bytes;
    st.entries.insert(
        key,
        ServiceNotifyEntry {
            service_name,
            control_code: dw_control_code,
            generation: entry_gen,
            accounted_bytes: new_bytes,
        },
    );
    drop(st);

    set_last_error(saved);
    ERROR_SUCCESS as LONG
}

unsafe fn service_notification_deregister_impl(
    psz_service_name: *const u8,
    kind: StrKind,
) -> LONG {
    let saved = last_error();
    let name_opt = match read_opt_guest_str(psz_service_name, kind, MAX_SERVICE_NAME_CHARS + 1) {
        Ok(opt) => opt,
        Err(rc) => {
            set_last_error(saved);
            return rc as LONG;
        }
    };
    // Exact Win2000 behavior (`0x7798ccc9`, `0x7798cc52`, `0x7798cc80`): NULL -> NO_ERROR.
    let Some(service_name) = name_opt else {
        set_last_error(saved);
        return ERROR_SUCCESS as LONG;
    };
    if !is_valid_service_name(&service_name) {
        set_last_error(saved);
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let key = service_name.to_ascii_lowercase();
    let mut st = service_notify_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ = st.remove_entry(&key);
    drop(st);

    set_last_error(saved);
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn DnsServiceNotificationRegister_A(
    psz_service_name: LPCSTR,
    dw_control_code: DWORD,
) -> LONG {
    service_notification_register_impl(psz_service_name, dw_control_code, StrKind::Ansi)
}

pub unsafe extern "win64" fn DnsServiceNotificationRegister_UTF8(
    psz_service_name: LPCSTR,
    dw_control_code: DWORD,
) -> LONG {
    service_notification_register_impl(psz_service_name, dw_control_code, StrKind::Utf8)
}

pub unsafe extern "win64" fn DnsServiceNotificationRegister_W(
    psz_service_name: LPCWSTR,
    dw_control_code: DWORD,
) -> LONG {
    service_notification_register_impl(psz_service_name.cast(), dw_control_code, StrKind::Wide)
}

pub unsafe extern "win64" fn DnsServiceNotificationDeregister_A(
    psz_service_name: LPCSTR,
) -> LONG {
    service_notification_deregister_impl(psz_service_name, StrKind::Ansi)
}

pub unsafe extern "win64" fn DnsServiceNotificationDeregister_UTF8(
    psz_service_name: LPCSTR,
) -> LONG {
    service_notification_deregister_impl(psz_service_name, StrKind::Utf8)
}

pub unsafe extern "win64" fn DnsServiceNotificationDeregister_W(
    psz_service_name: LPCWSTR,
) -> LONG {
    service_notification_deregister_impl(psz_service_name.cast(), StrKind::Wide)
}

// ---------------------------------------------------------------------------
// Native unit tests (must remain strictly at bottom for win32-rt/build.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CreateServiceW, DeleteService, RegDeleteTreeW, RegDeleteValueW,
        RegisterServiceCtrlHandlerExW, SetServiceStatus,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use super::super::{
        rd_data_u32, DnsDisableAdapterDomainNameRegistration, DnsDisableDynamicRegistration,
        DnsEnableAdapterDomainNameRegistration, DnsEnableDynamicRegistration, DnsQuery_A,
        DnsQuery_UTF8, DnsQuery_W, DnsRemoveRegistrations, DnsSetMaxNumberOfAddressesToRegister,
        DnsUpdateTest_W, DNS_ERROR_RCODE_YXDOMAIN, DNS_INFO_NO_RECORDS, DNS_QUERY_NO_WIRE_QUERY,
    };
    use crate::types::TRUE;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Duration;

    const WAIT_OBJECT_0: u32 = 0;
    const ERROR_CHILD_MUST_BE_VOLATILE: DWORD = 1021;
    const REG_OPTION_VOLATILE: u32 = 1;
    const SC_MANAGER_CREATE_SERVICE: u32 = 0x0002;
    const SERVICE_ALL_ACCESS: u32 = 0x000F_01FF;
    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x10;
    const SERVICE_DEMAND_START: u32 = 0x3;
    const SERVICE_ERROR_NORMAL: u32 = 0x1;

    unsafe fn reg_read_dword(hkey: HANDLE, value_name: &str) -> Option<DWORD> {
        reg_read_dword_checked(hkey, value_name).ok().flatten()
    }

    fn make_entry_v4(ip: [u8; 4], options: DWORD) -> RegisterHostEntry {
        let mut raw = [0u8; 16];
        raw[..4].copy_from_slice(&ip);
        let q0 = u64::from_ne_bytes(raw[..8].try_into().unwrap());
        let q1 = u64::from_ne_bytes(raw[8..16].try_into().unwrap());
        RegisterHostEntry {
            addr: [q0, q1],
            dw_options: options,
            _pad: 0,
        }
    }

    fn make_entry_v6(ip6: [u8; 16], options: DWORD) -> RegisterHostEntry {
        let q0 = u64::from_ne_bytes(ip6[..8].try_into().unwrap());
        let q1 = u64::from_ne_bytes(ip6[8..16].try_into().unwrap());
        RegisterHostEntry {
            addr: [q0, q1],
            dw_options: options,
            _pad: 0,
        }
    }

    fn pack_unaligned<T: Copy>(items: &[T]) -> Vec<u8> {
        let sz = std::mem::size_of::<T>();
        let mut buf = vec![0xAAu8; 1 + items.len() * sz + 1];
        unsafe {
            for (i, &item) in items.iter().enumerate() {
                write_unaligned(buf.as_mut_ptr().add(1 + i * sz).cast::<T>(), item);
            }
        }
        buf
    }

    unsafe fn reset_test_env() {
        let _ = DnsAsyncRegisterTerm();
        let _ = DnsDhcpSrvRegisterTerm();
        let _ = DnsRemoveRegistrations();
        {
            let mut st = service_notify_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.entries.clear();
            st.total_bytes = 0;
        }
        DnsEnableDynamicRegistration(null());
        // Clear any stray DisableWanDynamicUpdate / DisableReverseAddressRegistrations.
        let tcpip_w = to_wide_z(TCPIP_PARAMS_KEY);
        let mut hk: HANDLE = null_mut();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE_VAL as HANDLE,
            tcpip_w.as_ptr(),
            0,
            KEY_READ_WRITE_ACCESS,
            &mut hk,
        ) == ERROR_SUCCESS
            && !hk.is_null()
        {
            for name in [
                "DisableWanDynamicUpdate",
                "DisableReverseAddressRegistrations",
                "DefaultRegistrationTTL",
                "Domain",
            ] {
                let nw = to_wide_z(name);
                let _ = RegDeleteValueW(hk, nw.as_ptr());
            }
            RegCloseKey(hk);
        }
        for sub in [
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\Reg115Test",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\NotifyAdapters",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\ProtectedScope",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\VolatileParent",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\ErrScope",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\BudgetScope",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\ShutdownScope",
            r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\{LEAF-RESET-NIC}",
            r"Software\Reg115Untouched",
        ] {
            let sub_w = to_wide_z(sub);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE_VAL as HANDLE, sub_w.as_ptr());
        }
    }

    #[test]
    fn async_register_lifecycle_policy_registry_and_deregister() {
        unsafe {
            reset_test_env();

            // Uninitialized guards.
            assert_eq!(DnsAsyncRegisterTerm(), ERROR_INTERNAL_ERROR);
            let adapter_w = to_wide_z("{REG115-ASYNC-NIC}");
            let host_w = to_wide_z("alpha115");
            let dom_w = to_wide_z("reg115.local");
            let e1 = make_entry_v4([198, 51, 100, 11], REGISTER_HOST_A | REGISTER_HOST_PTR);
            let srv = u32::from_ne_bytes([198, 51, 100, 1]);
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    adapter_w.as_ptr(),
                    host_w.as_ptr(),
                    &e1,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    null_mut(),
                    300,
                    0,
                ),
                ERROR_SERVICE_NOT_ACTIVE
            );

            // Global DisableDynamicUpdate blocks Init with ERROR_INVALID_OPERATION (0x10dd).
            DnsDisableDynamicRegistration(null());
            assert_eq!(DnsAsyncRegisterInit(null()), ERROR_INVALID_OPERATION);
            DnsEnableDynamicRegistration(null());

            // Bad root key rejected.
            assert_eq!(DnsAsyncRegisterInit(1usize as LPCSTR), ERROR_INVALID_PARAMETER);
            assert_eq!(
                DnsAsyncRegisterInit(b"System\\..\\Bad\0".as_ptr()),
                ERROR_INVALID_PARAMETER
            );

            // Custom unaligned root key under DNSRegisteredAdapters succeeds;
            // second Init returns ERROR_INTERNAL_ERROR.
            let root_buf = b"\xCCSystem\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\Reg115Test\0\xCC";
            assert_eq!(
                DnsAsyncRegisterInit(root_buf.as_ptr().add(1)),
                ERROR_SUCCESS
            );
            assert_eq!(root_buf[0], 0xCC);
            assert_eq!(DnsAsyncRegisterInit(null()), ERROR_INTERNAL_ERROR);

            // Configure per-adapter policies via policy107.
            DnsEnableDynamicRegistration(adapter_w.as_ptr());
            DnsEnableAdapterDomainNameRegistration(adapter_w.as_ptr());
            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(adapter_w.as_ptr(), 2),
                TRUE
            );

            // Register unaligned IPv4 + IPv6 entries with unaligned status & server list.
            let v6_bytes: [u8; 16] = [
                0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x11,
            ];
            let entries = [
                make_entry_v4([198, 51, 100, 11], REGISTER_HOST_A | REGISTER_HOST_PTR),
                make_entry_v6(v6_bytes, REGISTER_HOST_AAAA),
                make_entry_v4([198, 51, 100, 99], REGISTER_HOST_A), // clamped by max=2
            ];
            let addrs_buf = pack_unaligned(&entries);
            let srvs_buf = pack_unaligned(&[srv]);
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            let mut st_buf = pack_unaligned(&[RegisterHostStatus {
                h_done_event: ev,
                dw_status: 0xDEAD_BEEF,
                _pad: 0,
            }]);

            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    adapter_w.as_ptr(),
                    host_w.as_ptr(),
                    addrs_buf.as_ptr().add(1).cast(),
                    entries.len() as DWORD,
                    srvs_buf.as_ptr().add(1).cast(),
                    1,
                    dom_w.as_ptr(),
                    st_buf.as_mut_ptr().add(1).cast(),
                    450,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(st_buf[0], 0xAA);
            assert_eq!(*st_buf.last().unwrap(), 0xAA);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let out_st = read_unaligned(st_buf.as_ptr().add(1).cast::<RegisterHostStatus>());
            assert_eq!(out_st.dw_status, ERROR_SUCCESS);

            // Verify forward A, AAAA, reverse PTR, and DnsUpdateTest integration.
            let fqdn_w = to_wide_z("alpha115.reg115.local");
            assert_eq!(
                DnsUpdateTest_W(null_mut(), fqdn_w.as_ptr(), 0, null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );
            let mut rec_a: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    fqdn_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec_a,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!rec_a.is_null());
            assert_eq!(rd_data_u32(rec_a, 0), u32::from_ne_bytes([198, 51, 100, 11]));
            assert!(rd_hdr(rec_a).p_next.is_null()); // 3rd entry was clamped
            DnsRecordListFree(rec_a, DNS_FREE_RECORD_LIST);

            let mut rec_aaaa: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_A(
                    b"alpha115.reg115.local\0".as_ptr(),
                    DNS_TYPE_AAAA,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec_aaaa,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!rec_aaaa.is_null());
            let mut got_v6 = [0u8; 16];
            copy_nonoverlapping(rec_aaaa.add(DNS_RECORD_HEADER_SIZE), got_v6.as_mut_ptr(), 16);
            assert_eq!(got_v6, v6_bytes);
            DnsRecordListFree(rec_aaaa, DNS_FREE_RECORD_LIST);

            let mut rec_ptr: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_UTF8(
                    b"11.100.51.198.in-addr.arpa\0".as_ptr(),
                    DNS_TYPE_PTR,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec_ptr,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!rec_ptr.is_null());
            let ptr_target =
                read_str_charset(rd_data_ptr(rec_ptr, 0), DNS_CHARSET_UTF8).unwrap();
            assert_eq!(ptr_target, "alpha115.reg115.local");
            DnsRecordListFree(rec_ptr, DNS_FREE_RECORD_LIST);

            // Verify W2K registry snapshot written under constrained custom root key.
            let reg_sub = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\Reg115Test\{REG115-ASYNC-NIC}",
            );
            let mut hk: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    reg_sub.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_read_dword(hk, "RegisteredTTL"), Some(450));
            assert_eq!(reg_read_dword(hk, "RegisteredAddressCount"), Some(2));
            assert_eq!(reg_read_dword(hk, "RegisteredSinceBoot"), Some(1));
            assert_eq!(reg_read_dword(hk, "DNSServerAddressCount"), Some(1));
            assert_eq!(
                reg_read_dword(hk, "RegisteredFlags"),
                Some(REG_FLAG_FWD | REG_FLAG_PTR)
            );
            RegCloseKey(hk);

            // Deregister via `_UTF8` removes DNS records and registry key.
            assert_eq!(
                DnsAsyncRegisterHostAddrs_UTF8(
                    b"{REG115-ASYNC-NIC}\0".as_ptr(),
                    null(),
                    null(),
                    0,
                    null(),
                    0,
                    null(),
                    st_buf.as_mut_ptr().add(1).cast(),
                    0,
                    DYNDNS_REG_DEREGISTER,
                ),
                ERROR_SUCCESS
            );
            let mut missing: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    fqdn_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut missing,
                    null_mut(),
                ),
                DNS_INFO_NO_RECORDS
            );
            let mut hk2: HANDLE = null_mut();
            assert_ne!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    reg_sub.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk2,
                ),
                ERROR_SUCCESS
            );

            // No DNS servers on non-remove returns ERROR_INVALID_PARAMETER and signals status=0.
            let ev2 = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut st2 = RegisterHostStatus {
                h_done_event: ev2,
                dw_status: 999,
                _pad: 0,
            };
            assert_eq!(
                DnsAsyncRegisterHostAddrs_A(
                    b"{REG115-ASYNC-NIC}\0".as_ptr(),
                    b"alpha115\0".as_ptr(),
                    &e1,
                    1,
                    null(),
                    0,
                    b"reg115.local\0".as_ptr(),
                    &mut st2,
                    100,
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(st2.dw_status, ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_OBJECT_0);

            // Adapter-domain disabled + no primary domain -> ERROR_INVALID_PARAMETER.
            DnsDisableAdapterDomainNameRegistration(adapter_w.as_ptr());
            assert_eq!(
                DnsAsyncRegisterHostAddrs_A(
                    b"{REG115-ASYNC-NIC}\0".as_ptr(),
                    b"alpha115\0".as_ptr(),
                    &e1,
                    1,
                    &srv,
                    1,
                    b"reg115.local\0".as_ptr(),
                    null_mut(),
                    100,
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );

            // Terminate and re-init cleanly.
            assert_eq!(DnsAsyncRegisterTerm(), ERROR_SUCCESS);
            assert_eq!(DnsAsyncRegisterTerm(), ERROR_INTERNAL_ERROR);
            assert_eq!(DnsAsyncRegisterInit(root_buf.as_ptr().add(1)), ERROR_SUCCESS);
            assert_eq!(DnsAsyncRegisterTerm(), ERROR_SUCCESS);

            CloseHandle(ev);
            CloseHandle(ev2);
            reset_test_env();
        }
    }

    static DHCP_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static DHCP_CB_LAST_STATUS: AtomicU32 = AtomicU32::new(0xDEAD);
    static DHCP_CB_LAST_CTX: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn dhcp_reentrant_cb(status: DWORD, ctx: LPVOID) {
        let count = DHCP_CB_COUNT.fetch_add(1, Ordering::SeqCst) + 1;
        DHCP_CB_LAST_STATUS.store(status, Ordering::SeqCst);
        DHCP_CB_LAST_CTX.store(ctx as usize as u32, Ordering::SeqCst);
        // Re-enter DnsDhcpSrvRegisterHostName_W once from inside the callback,
        // verifying no lock is held during callback execution.
        if count == 1 {
            let nested_entry = make_entry_v4([198, 51, 100, 42], REGISTER_HOST_A | REGISTER_HOST_PTR);
            let nested_name = to_wide_z("nested115.reg115.local");
            let cb_va = dhcp_reentrant_cb as *const () as usize;
            let rc = DnsDhcpSrvRegisterHostName_W(
                &nested_entry,
                nested_name.as_ptr(),
                180,
                DYNDNS_ADD_ENTRY | DYNDNS_REG_FWD,
                cb_va as LPVOID,
                0x2222usize as LPVOID,
                null(),
                0,
            );
            assert_eq!(rc, ERROR_SUCCESS);
        }
    }

    unsafe extern "win64" fn dhcp_term_cb(status: DWORD, _ctx: LPVOID) {
        DHCP_CB_LAST_STATUS.store(status, Ordering::SeqCst);
        assert_eq!(DnsDhcpSrvRegisterTerm(), ERROR_SUCCESS);
    }

    #[test]
    fn dhcp_srv_register_add_delete_reentry_and_validation() {
        unsafe {
            reset_test_env();
            DHCP_CB_COUNT.store(0, Ordering::SeqCst);
            DHCP_CB_LAST_STATUS.store(0xDEAD, Ordering::SeqCst);
            DHCP_CB_LAST_CTX.store(0, Ordering::SeqCst);

            let cb_va = dhcp_reentrant_cb as *const () as usize;
            crate::register_native_va(cb_va as u64, cb_va);
            let term_cb_va = dhcp_term_cb as *const () as usize;
            crate::register_native_va(term_cb_va as u64, term_cb_va);

            let entry = make_entry_v4([198, 51, 100, 41], REGISTER_HOST_A | REGISTER_HOST_PTR);
            let name_w = to_wide_z("dhcp115.reg115.local");

            // Uninitialized -> ERROR_INVALID_PARAMETER; Term before Init -> ERROR_SUCCESS.
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &entry,
                    name_w.as_ptr(),
                    300,
                    DYNDNS_ADD_ENTRY | DYNDNS_REG_FWD,
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(DnsDhcpSrvRegisterTerm(), ERROR_SUCCESS);

            // Init (and idempotent second Init).
            assert_eq!(DnsDhcpSrvRegisterInit(), ERROR_SUCCESS);
            assert_eq!(DnsDhcpSrvRegisterInit(), ERROR_SUCCESS);

            // Reject invalid flag combinations, missing REGISTER_HOST_PTR, bad callback.
            let no_ptr = make_entry_v4([198, 51, 100, 41], REGISTER_HOST_A);
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &no_ptr,
                    name_w.as_ptr(),
                    300,
                    DYNDNS_ADD_ENTRY,
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &entry,
                    name_w.as_ptr(),
                    300,
                    DYNDNS_ADD_ENTRY | DYNDNS_DELETE_ENTRY,
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &entry,
                    null(),
                    300,
                    DYNDNS_ADD_ENTRY,
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &entry,
                    name_w.as_ptr(),
                    300,
                    DYNDNS_ADD_ENTRY | DYNDNS_REG_FWD,
                    0x1234usize as LPVOID, // non-executable bogus callback
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );

            // Unaligned HostAddr + reentrant callback adds both primary and nested entries.
            let entry_buf = pack_unaligned(&[entry]);
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    entry_buf.as_ptr().add(1).cast(),
                    name_w.as_ptr(),
                    240,
                    DYNDNS_ADD_ENTRY | DYNDNS_REG_FWD,
                    cb_va as LPVOID,
                    0x1111usize as LPVOID,
                    null(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(DHCP_CB_COUNT.load(Ordering::SeqCst), 2);
            assert_eq!(DHCP_CB_LAST_STATUS.load(Ordering::SeqCst), DNSSRV_SUCCESS);
            assert_eq!(DHCP_CB_LAST_CTX.load(Ordering::SeqCst), 0x2222);

            // Both forward A and reverse PTR exist in local DNS store.
            let mut rec: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    name_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(rd_data_u32(rec, 0), u32::from_ne_bytes([198, 51, 100, 41]));
            DnsRecordListFree(rec, DNS_FREE_RECORD_LIST);

            // Delete with NULL name resolves PTR -> deletes both forward A and PTR!
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    entry_buf.as_ptr().add(1).cast(),
                    null(),
                    0,
                    DYNDNS_DELETE_ENTRY | DYNDNS_REG_FWD,
                    term_cb_va as LPVOID,
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(DHCP_CB_LAST_STATUS.load(Ordering::SeqCst), DNSSRV_SUCCESS);

            let mut gone: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    name_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut gone,
                    null_mut(),
                ),
                DNS_INFO_NO_RECORDS
            );
            // Callback called DnsDhcpSrvRegisterTerm re-entrantly -> now uninitialized.
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &entry,
                    name_w.as_ptr(),
                    60,
                    DYNDNS_ADD_ENTRY,
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );

            reset_test_env();
        }
    }

    static SVC_NOTIFY_HITS: AtomicU32 = AtomicU32::new(0);
    static SVC_NOTIFY_LAST_CODE: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn test_svc_ctrl_ex(
        control: DWORD,
        _event_type: DWORD,
        _event_data: LPVOID,
        context: LPVOID,
    ) -> DWORD {
        SVC_NOTIFY_HITS.fetch_add(1, Ordering::SeqCst);
        SVC_NOTIFY_LAST_CODE.store(control, Ordering::SeqCst);
        // Re-entrantly deregister self if context == 1 (must not deadlock).
        if context as usize == 1 {
            let name_w = to_wide_z("Reg115NotifySvc");
            let _ = DnsServiceNotificationDeregister_W(name_w.as_ptr());
        }
        ERROR_SUCCESS
    }

    #[test]
    fn service_notification_registers_delivers_reenters_and_deregisters() {
        unsafe {
            reset_test_env();
            SVC_NOTIFY_HITS.store(0, Ordering::SeqCst);
            SVC_NOTIFY_LAST_CODE.store(0, Ordering::SeqCst);

            let handler_va = test_svc_ctrl_ex as *const () as usize;
            crate::register_native_va(handler_va as u64, handler_va);

            // NULL service names succeed without side effects (Win2000 contract).
            assert_eq!(DnsServiceNotificationRegister_A(null(), 6), ERROR_SUCCESS as LONG);
            assert_eq!(
                DnsServiceNotificationRegister_UTF8(null(), 6),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(DnsServiceNotificationRegister_W(null(), 6), ERROR_SUCCESS as LONG);
            assert_eq!(DnsServiceNotificationDeregister_A(null()), ERROR_SUCCESS as LONG);
            assert_eq!(
                DnsServiceNotificationDeregister_UTF8(null()),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(DnsServiceNotificationDeregister_W(null()), ERROR_SUCCESS as LONG);

            // Invalid pointers, empty names, bad control codes rejected.
            assert_eq!(
                DnsServiceNotificationRegister_W(1usize as LPCWSTR, 6),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsServiceNotificationRegister_A(b"\0".as_ptr(), 6),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsServiceNotificationRegister_UTF8(b"Reg115NotifySvc\0".as_ptr(), 0),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsServiceNotificationRegister_UTF8(b"Reg115NotifySvc\0".as_ptr(), 256),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsServiceNotificationDeregister_A(1usize as LPCSTR),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Register a real guest service in advapi32 SCM.
            let svc_w = to_wide_z("Reg115NotifySvc");
            let h_status = RegisterServiceCtrlHandlerExW(
                svc_w.as_ptr(),
                handler_va as *const std::ffi::c_void,
                1usize as LPVOID,
            );
            assert!(!h_status.is_null());
            let running = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: 4,
                dwControlsAccepted: 0x01,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(h_status, &running), TRUE);

            // Subscribe via _A, then update control code via _UTF8.
            assert_eq!(
                DnsServiceNotificationRegister_A(b"Reg115NotifySvc\0".as_ptr(), 6),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsServiceNotificationRegister_UTF8(b"reg115notifysvc\0".as_ptr(), 131),
                ERROR_SUCCESS as LONG
            );

            // Trigger via DnsAsyncRegisterHostAddrs_W -> service handler receives 131
            // and re-entrantly deregisters itself!
            let root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\NotifyAdapters\0";
            assert_eq!(DnsAsyncRegisterInit(root.as_ptr()), ERROR_SUCCESS);
            let adapter_w = to_wide_z("{REG115-NOTIFY-NIC}");
            DnsEnableDynamicRegistration(adapter_w.as_ptr());
            DnsEnableAdapterDomainNameRegistration(adapter_w.as_ptr());
            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(adapter_w.as_ptr(), 1),
                TRUE
            );
            let host_w = to_wide_z("svcnode115");
            let dom_w = to_wide_z("reg115.local");
            let entry = make_entry_v4([198, 51, 100, 77], REGISTER_HOST_A | REGISTER_HOST_PTR);
            let srv = u32::from_ne_bytes([198, 51, 100, 1]);

            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    adapter_w.as_ptr(),
                    host_w.as_ptr(),
                    &entry,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(SVC_NOTIFY_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(SVC_NOTIFY_LAST_CODE.load(Ordering::SeqCst), 131);

            // Second registration must NOT fire again because handler deregistered itself.
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    adapter_w.as_ptr(),
                    host_w.as_ptr(),
                    &entry,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(SVC_NOTIFY_HITS.load(Ordering::SeqCst), 1);

            // Re-register via _W and explicitly deregister via _A/_UTF8.
            assert_eq!(
                DnsServiceNotificationRegister_W(svc_w.as_ptr(), 6),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsServiceNotificationDeregister_A(b"Reg115NotifySvc\0".as_ptr()),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsServiceNotificationDeregister_UTF8(b"Reg115NotifySvc\0".as_ptr()),
                ERROR_SUCCESS as LONG
            );

            reset_test_env();
        }
    }

    #[test]
    fn reject_arbitrary_hklm_roots_subtree_resets_and_adapter_traversal() {
        unsafe {
            reset_test_env();

            // Pre-populate an unrelated HKLM key and a nested scope container under
            // DNSRegisteredAdapters, plus one genuine leaf entry to verify selective reset.
            let untouched_sub = to_wide_z(r"Software\Reg115Untouched\Child");
            let mut hk: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    untouched_sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_write_dword(hk, "RegisteredSinceBoot", 1), ERROR_SUCCESS);
            RegCloseKey(hk);

            let nested_sub = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\ProtectedScope\NestedChild",
            );
            hk = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    nested_sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_write_dword(hk, "RegisteredSinceBoot", 1), ERROR_SUCCESS);
            RegCloseKey(hk);

            let leaf_sub = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\{LEAF-RESET-NIC}",
            );
            hk = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    leaf_sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_write_dword(hk, "RegisteredSinceBoot", 1), ERROR_SUCCESS);
            RegCloseKey(hk);

            // Reject arbitrary HKLM paths, parent Tcpip\Parameters, prefix-spoofing,
            // traversal, forward slashes, and excessive depth.
            for bad_root in [
                b"\0".as_slice(),
                b"Software\\Reg115Untouched\0".as_slice(),
                b"Software\\ZeroReg115\\Adapters\0".as_slice(),
                b"System\\CurrentControlSet\\Services\0".as_slice(),
                b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\0".as_slice(),
                b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\0".as_slice(),
                b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdaptersEvil\0"
                    .as_slice(),
                b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\..\\Interfaces\0"
                    .as_slice(),
                b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters/Sub\0"
                    .as_slice(),
                b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\a\\b\\c\\d\\e\0"
                    .as_slice(),
            ] {
                assert_eq!(
                    DnsAsyncRegisterInit(bad_root.as_ptr()),
                    ERROR_INVALID_PARAMETER,
                    "expected invalid root rejection"
                );
            }

            // Unrelated HKLM subtree must remain completely untouched.
            hk = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    untouched_sub.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_read_dword(hk, "RegisteredSinceBoot"), Some(1));
            RegCloseKey(hk);

            // Refuse to initialize directly on an existing leaf adapter entry.
            let leaf_root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\{LEAF-RESET-NIC}\0";
            assert_eq!(DnsAsyncRegisterInit(leaf_root.as_ptr()), ERROR_ACCESS_DENIED);

            // Initializing on the default root resets ONLY the leaf entry, NOT the
            // nested scope container or its descendants.
            assert_eq!(DnsAsyncRegisterInit(null()), ERROR_SUCCESS);

            hk = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    leaf_sub.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_read_dword(hk, "RegisteredSinceBoot"), Some(0));
            RegCloseKey(hk);

            let scope_sub = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\ProtectedScope",
            );
            hk = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    scope_sub.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_read_dword(hk, "RegisteredSinceBoot"), None);
            RegCloseKey(hk);

            hk = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    nested_sub.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reg_read_dword(hk, "RegisteredSinceBoot"), Some(1));
            RegCloseKey(hk);

            // Attempting to overwrite or deregister the non-entry scope container fails
            // with ERROR_ACCESS_DENIED without clobbering or deleting it.
            let scope_adapter_w = to_wide_z("ProtectedScope");
            DnsEnableDynamicRegistration(scope_adapter_w.as_ptr());
            DnsEnableAdapterDomainNameRegistration(scope_adapter_w.as_ptr());
            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(scope_adapter_w.as_ptr(), 1),
                TRUE
            );
            let e1 = make_entry_v4([198, 51, 100, 15], REGISTER_HOST_A);
            let srv = u32::from_ne_bytes([198, 51, 100, 1]);
            let host_w = to_wide_z("scope115");
            let dom_w = to_wide_z("reg115.local");
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    scope_adapter_w.as_ptr(),
                    host_w.as_ptr(),
                    &e1,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                ),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    scope_adapter_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    null(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    DYNDNS_REG_DEREGISTER,
                ),
                ERROR_ACCESS_DENIED
            );

            // Reject separators, drive colons, control chars, and traversal in adapter names
            // across both register and deregister paths.
            for bad_adapter in [
                ".",
                "..",
                r"..\Interfaces",
                "../Interfaces",
                r"a\b",
                "a/b",
                "foo..bar",
                "c:nic",
                "bad\nnic",
            ] {
                let bad_w = to_wide_z(bad_adapter);
                let mut bad_a = bad_adapter.as_bytes().to_vec();
                bad_a.push(0);
                assert_eq!(
                    DnsAsyncRegisterHostAddrs_W(
                        bad_w.as_ptr(),
                        host_w.as_ptr(),
                        &e1,
                        1,
                        &srv,
                        1,
                        dom_w.as_ptr(),
                        null_mut(),
                        120,
                        0,
                    ),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    DnsAsyncRegisterHostAddrs_A(
                        bad_a.as_ptr(),
                        null(),
                        null(),
                        0,
                        null(),
                        0,
                        null(),
                        null_mut(),
                        0,
                        DYNDNS_REG_DEREGISTER,
                    ),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    DnsAsyncRegisterHostAddrs_UTF8(
                        bad_a.as_ptr(),
                        null(),
                        null(),
                        0,
                        null(),
                        0,
                        null(),
                        null_mut(),
                        0,
                        DYNDNS_REG_DEREGISTER,
                    ),
                    ERROR_INVALID_PARAMETER
                );
            }

            let scope_if = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\ProtectedScope",
            );
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE_VAL as HANDLE, scope_if.as_ptr());
            reset_test_env();
        }
    }

    #[test]
    fn propagate_registry_errors_on_init_write_and_deregister() {
        unsafe {
            reset_test_env();

            // Ensure shared ancestor `DNSRegisteredAdapters` is non-volatile first so
            // creating `VolatileParent` with `REG_OPTION_VOLATILE` does not make
            // `Services\Tcpip\Parameters\DNSRegisteredAdapters` volatile in isolation.
            let adapters_parent = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters",
            );
            let mut hk_parent: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    adapters_parent.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_ACCESS,
                    null_mut(),
                    &mut hk_parent,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(hk_parent);

            // Create a volatile parent key under DNSRegisteredAdapters so non-volatile
            // child creation fails deterministically with ERROR_CHILD_MUST_BE_VOLATILE.
            let vol_parent = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\VolatileParent",
            );
            let mut hk: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    vol_parent.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_READ_WRITE_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(hk);

            // 1. Init error propagation & clean rollback to Uninitialized.
            let vol_child_root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\VolatileParent\\Child\0";
            assert_eq!(
                DnsAsyncRegisterInit(vol_child_root.as_ptr()),
                ERROR_CHILD_MUST_BE_VOLATILE
            );

            // Because Init rolled back cleanly, initializing on the existing volatile parent succeeds.
            let vol_root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\VolatileParent\0";
            assert_eq!(DnsAsyncRegisterInit(vol_root.as_ptr()), ERROR_SUCCESS);

            // 2. HostAddrs registry write error propagation + DNS rollback + status signaling.
            let vol_adapter_w = to_wide_z("{VOL-NIC}");
            DnsEnableDynamicRegistration(vol_adapter_w.as_ptr());
            DnsEnableAdapterDomainNameRegistration(vol_adapter_w.as_ptr());
            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(vol_adapter_w.as_ptr(), 1),
                TRUE
            );
            let host_w = to_wide_z("volhost115");
            let dom_w = to_wide_z("reg115.local");
            let e1 = make_entry_v4([198, 51, 100, 81], REGISTER_HOST_A | REGISTER_HOST_PTR);
            let srv = u32::from_ne_bytes([198, 51, 100, 1]);
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut st = RegisterHostStatus {
                h_done_event: ev,
                dw_status: 0,
                _pad: 0,
            };
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    vol_adapter_w.as_ptr(),
                    host_w.as_ptr(),
                    &e1,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    &mut st,
                    120,
                    0,
                ),
                ERROR_CHILD_MUST_BE_VOLATILE
            );
            assert_eq!(st.dw_status, ERROR_CHILD_MUST_BE_VOLATILE);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            // DNS record written before the registry failure must have been rolled back.
            let fqdn_w = to_wide_z("volhost115.reg115.local");
            let mut rec: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    fqdn_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec,
                    null_mut(),
                ),
                DNS_INFO_NO_RECORDS
            );
            CloseHandle(ev);
            assert_eq!(DnsAsyncRegisterTerm(), ERROR_SUCCESS);

            // 3. Deregister registry error propagation when adapter entry acquires a child key.
            let err_root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ErrScope\0";
            assert_eq!(DnsAsyncRegisterInit(err_root.as_ptr()), ERROR_SUCCESS);
            let locked_w = to_wide_z("{LOCKED-NIC}");
            DnsEnableDynamicRegistration(locked_w.as_ptr());
            DnsEnableAdapterDomainNameRegistration(locked_w.as_ptr());
            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(locked_w.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    locked_w.as_ptr(),
                    host_w.as_ptr(),
                    &e1,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                ),
                ERROR_SUCCESS
            );
            let ext_child = to_wide_z(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\ErrScope\{LOCKED-NIC}\ExternalChild",
            );
            hk = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    ext_child.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(hk);
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    locked_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    null(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    DYNDNS_REG_DEREGISTER,
                ),
                ERROR_ACCESS_DENIED
            );

            for iface in [
                r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{VOL-NIC}",
                r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{LOCKED-NIC}",
            ] {
                let w = to_wide_z(iface);
                let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE_VAL as HANDLE, w.as_ptr());
            }
            reset_test_env();
        }
    }

    #[test]
    fn validate_real_scm_subscribers_and_prune_deleted_service() {
        unsafe {
            reset_test_env();

            // Non-existent SCM service must be rejected across all encodings.
            assert_eq!(
                DnsServiceNotificationRegister_A(b"NoSuchReg115Svc\0".as_ptr(), 6),
                ERROR_SERVICE_DOES_NOT_EXIST as LONG
            );
            assert_eq!(
                DnsServiceNotificationRegister_UTF8(b"NoSuchReg115Svc\0".as_ptr(), 6),
                ERROR_SERVICE_DOES_NOT_EXIST as LONG
            );
            let missing_w = to_wide_z("NoSuchReg115Svc");
            assert_eq!(
                DnsServiceNotificationRegister_W(missing_w.as_ptr(), 6),
                ERROR_SERVICE_DOES_NOT_EXIST as LONG
            );
            {
                let st = service_notify_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                assert!(st.entries.is_empty());
                assert_eq!(st.total_bytes, 0);
            }

            // Create a real service in advapi32 SCM, subscribe, delete the service, and
            // verify both immediate re-subscribe rejection and dispatch-time pruning.
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CREATE_SERVICE);
            assert!(!scm.is_null());
            let svc_w = to_wide_z("Reg115EphemeralSvc");
            let bin_w = to_wide_z(r"C:\Windows\System32\svchost.exe");
            let h_svc = CreateServiceW(
                scm,
                svc_w.as_ptr(),
                svc_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_svc.is_null());
            assert_eq!(
                DnsServiceNotificationRegister_W(svc_w.as_ptr(), 6),
                ERROR_SUCCESS as LONG
            );
            {
                let st = service_notify_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                assert!(st.entries.contains_key("reg115ephemeralsvc"));
                assert!(st.total_bytes > 0);
            }

            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);

            assert_eq!(
                DnsServiceNotificationRegister_W(svc_w.as_ptr(), 6),
                ERROR_SERVICE_DOES_NOT_EXIST as LONG
            );

            // Dispatch prunes the deleted service from the subscriber table.
            dispatch_service_notifications();
            {
                let st = service_notify_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                assert!(st.entries.is_empty());
                assert_eq!(st.total_bytes, 0);
            }

            reset_test_env();
        }
    }

    #[test]
    fn constrain_aggregate_memory_for_adapters_and_notifications() {
        unsafe {
            reset_test_env();

            let budget_root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\BudgetScope\0";
            assert_eq!(DnsAsyncRegisterInit(budget_root.as_ptr()), ERROR_SUCCESS);

            // Each registration carries MAX_DNS_SERVER_COUNT * 4 = 16 KiB of server payload,
            // so aggregate MAX_ASYNC_STATE_BYTES (1 MiB) triggers well below MAX_TRACKED_ADAPTERS.
            let big_srvs = vec![u32::from_ne_bytes([198, 51, 100, 1]); MAX_DNS_SERVER_COUNT];
            let dom_w = to_wide_z("budget115.local");
            let mut created_adapters: Vec<String> = Vec::new();
            let mut oom_idx: Option<usize> = None;

            for i in 0..=MAX_TRACKED_ADAPTERS {
                let aname = format!("BUDGET-NIC-{i}");
                let aw = to_wide_z(&aname);
                DnsEnableDynamicRegistration(aw.as_ptr());
                DnsEnableAdapterDomainNameRegistration(aw.as_ptr());
                assert_eq!(DnsSetMaxNumberOfAddressesToRegister(aw.as_ptr(), 1), TRUE);
                created_adapters.push(aname.clone());

                let host = format!("bhost{i}");
                let hw = to_wide_z(&host);
                let e = make_entry_v4(
                    [198, 51, 100, ((i % 250) + 1) as u8],
                    REGISTER_HOST_A,
                );
                let rc = DnsAsyncRegisterHostAddrs_W(
                    aw.as_ptr(),
                    hw.as_ptr(),
                    &e,
                    1,
                    big_srvs.as_ptr(),
                    big_srvs.len() as DWORD,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                );
                if rc == ERROR_NOT_ENOUGH_MEMORY {
                    oom_idx = Some(i);
                    break;
                }
                assert_eq!(rc, ERROR_SUCCESS);
            }

            let rejected_i = oom_idx.expect("aggregate memory cap must trigger ERROR_NOT_ENOUGH_MEMORY");
            assert!(rejected_i > 0);

            // Rejected adapter must not leak DNS records or HKLM keys.
            let rejected_fqdn = to_wide_z(&format!("bhost{rejected_i}.budget115.local"));
            let mut rec: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    rejected_fqdn.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec,
                    null_mut(),
                ),
                DNS_INFO_NO_RECORDS
            );
            let rejected_reg = to_wide_z(&format!(
                r"System\CurrentControlSet\Services\Tcpip\Parameters\DNSRegisteredAdapters\BudgetScope\BUDGET-NIC-{rejected_i}"
            ));
            let mut hk: HANDLE = null_mut();
            assert_ne!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    rejected_reg.as_ptr(),
                    0,
                    KEY_READ_ACCESS,
                    &mut hk,
                ),
                ERROR_SUCCESS
            );

            // Deregistering BUDGET-NIC-0 reclaims aggregate quota so the rejected adapter succeeds.
            let first_w = to_wide_z("BUDGET-NIC-0");
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    first_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    null(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    DYNDNS_REG_DEREGISTER,
                ),
                ERROR_SUCCESS
            );
            let retry_w = to_wide_z(&format!("BUDGET-NIC-{rejected_i}"));
            let retry_host = to_wide_z(&format!("bhost{rejected_i}"));
            let retry_entry = make_entry_v4([198, 51, 100, 250], REGISTER_HOST_A);
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    retry_w.as_ptr(),
                    retry_host.as_ptr(),
                    &retry_entry,
                    1,
                    big_srvs.as_ptr(),
                    big_srvs.len() as DWORD,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                ),
                ERROR_SUCCESS
            );

            assert_eq!(DnsAsyncRegisterTerm(), ERROR_SUCCESS);
            {
                let st = async_reg_sync()
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                assert!(st.adapters.is_empty());
                assert_eq!(st.total_bytes, 0);
                assert_eq!(st.total_ptrs, 0);
                assert_eq!(st.reserved_bytes, 0);
                assert_eq!(st.reserved_new_adapters, 0);
            }

            for aname in created_adapters {
                let iface = to_wide_z(&format!(
                    r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{aname}"
                ));
                let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE_VAL as HANDLE, iface.as_ptr());
            }
            reset_test_env();
        }
    }

    static DHCP_BLOCK_ENTERED: AtomicBool = AtomicBool::new(false);
    static DHCP_BLOCK_RELEASE: AtomicBool = AtomicBool::new(false);

    unsafe extern "win64" fn dhcp_blocking_cb(_status: DWORD, _ctx: LPVOID) {
        DHCP_BLOCK_ENTERED.store(true, Ordering::SeqCst);
        while !DHCP_BLOCK_RELEASE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn guard_shutdown_races_async_and_dhcp() {
        unsafe {
            reset_test_env();

            // 1. DnsAsyncRegisterTerm drains in-flight work on other threads and blocks
            //    concurrent Init / HostAddrs while Terminating.
            let shutdown_root = b"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ShutdownScope\0";
            assert_eq!(DnsAsyncRegisterInit(shutdown_root.as_ptr()), ERROR_SUCCESS);

            let main_tid = std::thread::current().id();
            {
                let mut st = async_reg_sync()
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *st.active_by_thread.entry(main_tid).or_insert(0) += 1;
            }
            let guard = AsyncInFlightGuard {
                tid: main_tid,
                active: true,
            };

            let term_done = std::sync::Arc::new(AtomicBool::new(false));
            let term_done_bg = std::sync::Arc::clone(&term_done);
            let term_thread = std::thread::spawn(move || {
                let rc = DnsAsyncRegisterTerm();
                term_done_bg.store(true, Ordering::SeqCst);
                rc
            });

            // Wait until the background thread enters AsyncPhase::Terminating.
            for _ in 0..200 {
                let phase = async_reg_sync()
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .phase;
                if phase == AsyncPhase::Terminating {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!term_done.load(Ordering::SeqCst));

            // While Terminating, concurrent HostAddrs & Init are rejected immediately.
            let nic_w = to_wide_z("{SHUTDOWN-NIC}");
            let host_w = to_wide_z("shut115");
            let dom_w = to_wide_z("reg115.local");
            let e1 = make_entry_v4([198, 51, 100, 91], REGISTER_HOST_A);
            let srv = u32::from_ne_bytes([198, 51, 100, 1]);
            assert_eq!(
                DnsAsyncRegisterHostAddrs_W(
                    nic_w.as_ptr(),
                    host_w.as_ptr(),
                    &e1,
                    1,
                    &srv,
                    1,
                    dom_w.as_ptr(),
                    null_mut(),
                    120,
                    0,
                ),
                ERROR_SERVICE_NOT_ACTIVE
            );
            assert_eq!(DnsAsyncRegisterInit(null()), ERROR_INTERNAL_ERROR);

            guard.finish();
            assert_eq!(term_thread.join().unwrap(), ERROR_SUCCESS);
            assert!(term_done.load(Ordering::SeqCst));
            assert_eq!(
                async_reg_sync()
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .phase,
                AsyncPhase::Uninitialized
            );

            // 2. DnsDhcpSrvRegisterTerm waits for an in-flight guest callback on another
            //    thread to finish before returning.
            DHCP_BLOCK_ENTERED.store(false, Ordering::SeqCst);
            DHCP_BLOCK_RELEASE.store(false, Ordering::SeqCst);
            let block_cb_va = dhcp_blocking_cb as *const () as usize;
            crate::register_native_va(block_cb_va as u64, block_cb_va);

            assert_eq!(DnsDhcpSrvRegisterInit(), ERROR_SUCCESS);
            let worker = std::thread::spawn(move || {
                let entry = make_entry_v4([198, 51, 100, 92], REGISTER_HOST_A | REGISTER_HOST_PTR);
                let name = to_wide_z("dhcp-shutdown115.reg115.local");
                DnsDhcpSrvRegisterHostName_W(
                        &entry,
                        name.as_ptr(),
                        120,
                        DYNDNS_ADD_ENTRY | DYNDNS_REG_FWD,
                        block_cb_va as LPVOID,
                        null_mut(),
                        null(),
                        0,
                )
            });

            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !DHCP_BLOCK_ENTERED.load(Ordering::SeqCst) {
                if worker.is_finished() || std::time::Instant::now() >= deadline {
                    DHCP_BLOCK_RELEASE.store(true, Ordering::SeqCst);
                    panic!("DHCP callback did not enter before the deadline");
                }
                std::thread::sleep(Duration::from_millis(1));
            }

            let dhcp_term_done = std::sync::Arc::new(AtomicBool::new(false));
            let dhcp_term_done_bg = std::sync::Arc::clone(&dhcp_term_done);
            let dhcp_term_thread = std::thread::spawn(move || {
                let rc = DnsDhcpSrvRegisterTerm();
                dhcp_term_done_bg.store(true, Ordering::SeqCst);
                rc
            });

            std::thread::sleep(Duration::from_millis(20));
            assert!(!dhcp_term_done.load(Ordering::SeqCst));

            // New DHCP registrations must be rejected immediately once Term starts.
            let probe_entry = make_entry_v4([198, 51, 100, 93], REGISTER_HOST_A | REGISTER_HOST_PTR);
            let probe_name = to_wide_z("dhcp-rejected115.reg115.local");
            assert_eq!(
                DnsDhcpSrvRegisterHostName_W(
                    &probe_entry,
                    probe_name.as_ptr(),
                    120,
                    DYNDNS_ADD_ENTRY,
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );

            DHCP_BLOCK_RELEASE.store(true, Ordering::SeqCst);
            assert_eq!(worker.join().unwrap(), ERROR_SUCCESS);
            assert_eq!(dhcp_term_thread.join().unwrap(), ERROR_SUCCESS);
            assert!(dhcp_term_done.load(Ordering::SeqCst));

            reset_test_env();
        }
    }
}
