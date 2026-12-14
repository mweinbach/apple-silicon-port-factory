//! Retail Windows 10 x64 `dhcpcsvc.dll` (and historical XP/2003 export
//! spelling `DhcpGetDhcpServicedConnctions`) connection-state notification,
//! class, PnP refresh, vendor-option, and serviced-adapter APIs backed strictly
//! by genuine guest-local state (server-owned kernel `Event` objects, guest
//! registry, per-adapter backing, ProcessHeap, effective guest token
//! authorization, and `super::enumerate_host_adapters` / `super::find_adapter`).
//!
//! # Verified retail ABI & behavior (`llvm-objdump -p/-d` + matched PDBs)
//! Verified statically against Windows 10 `10.0.19041` x64 `dhcpcsvc.dll` +
//! `dhcpcsvc.pdb` (`F08BDBE52380109F37D2819B4070A0821`) and `dhcpcore.dll` +
//! `dhcpcore.pdb` (`8EC346DD88BB19F883C0264E6C7484881`):
//! - `DhcpRegisterConnectionStateNotification` (ord #44, RVA `0x8d80`;
//!   `dhcpcore!RpcSrvRegisterConnectionStateNotification` `0x2d260`,
//!   `RegisterConnectionStateNotification` `0x3f59c`, `AddNotificationEvent`
//!   `0x3d958`):
//!   `DWORD WINAPI DhcpRegisterConnectionStateNotification(DWORD dwNotificationType,
//!   HANDLE *phEvent, LPWSTR *ppwszEventName)`.
//!   Requires authenticated guest caller, non-null non-overlapping writable
//!   `phEvent` and `ppwszEventName`, and `(dwNotificationType & 0x0f) != 0`.
//!   Creates a collision-free auto-reset named event `L"Global\\<uuid>"` owned
//!   internally via `Arc<Event>` (no guest-closeable server handle leaked into
//!   the guest handle table), inserts only the caller's handle for `*phEvent`,
//!   allocates `*ppwszEventName` on the ProcessHeap (`DhcpAlloc`), and
//!   registers one bounded node per bit in `{0x1, 0x2, 0x4, 0x8}`.
//! - `DhcpDeRegisterConnectionStateNotification` (ord #6, RVA `0x6280`;
//!   `dhcpcore!DeRegisterConnectionStateNotification` `0x3dcac`):
//!   `DWORD WINAPI DhcpDeRegisterConnectionStateNotification(DWORD dwNotificationType,
//!   LPWSTR pwszEventName)`.
//!   Removes entries matching `pwszEventName` (case-sensitive) and overlapping
//!   `dwNotificationType & 0x0f`, dropping server event references outside the
//!   registry lock; returns `ERROR_INVALID_PARAMETER` if none match.
//! - `DhcpGetNotificationStatus` (ord #25, RVA `0x7ad0`;
//!   `dhcpcore!GetNotificationStatus` `0x3ef10`):
//!   `DWORD WINAPI DhcpGetNotificationStatus(LPWSTR pwszEventName,
//!   PDHCP_NOTIFICATION_STATUS_ARRAY pStatusArray)`.
//!   Requires zeroed input (`pElements == NULL && dwNumElements == 0`) and a
//!   registered `pwszEventName`; atomically drains queued adapter names (with
//!   rollback by unique entry ID on OOM/write failure so concurrent callers
//!   never double-deliver or drop items), and allocates ProcessHeap
//!   `DhcpNotificationStatus` elements (24 bytes each: `u16 wEventType @ 0`,
//!   `LPWSTR *ppwszAdapterNames @ 8`, `DWORD dwNumAdapters @ 16`).
//! - `DhcpEnumClasses` (ord #13, RVA `0xe9c0`;
//!   `ConvertFromBufferToClassInfo` `0x11ea4`, `ConvertClassIdNameToBin` `0x0fba4`):
//!   `DWORD WINAPI DhcpEnumClasses(DWORD Flags, LPWSTR AdapterName, PDWORD Size,
//!   PVOID ClassInfoArray)`.
//!   Requires `Flags == 0`, valid `AdapterName` and `Size`; returns
//!   `ERROR_INVALID_DATA` (`13`) if `ClassInfoArray == NULL && *Size != 0`.
//!   Reads genuine guest adapter class state from Windows interface registry
//!   values `DhcpClassId` / `DhcpClassIdBin`, synchronizes per-adapter backing,
//!   and packs 40-byte `DhcpClassInfo` records + inline aligned data/UTF-16
//!   strings into `ClassInfoArray`, writing required bytes on
//!   `ERROR_MORE_DATA` (`234`) or element count on `ERROR_SUCCESS`.
//! - `DhcpHandlePnPEvent` (ord #31, RVA `0xeca0`; `FixupDhcpClassId` `0x0fe1c`,
//!   `GetRegistryClassIdName` `0x0ff10`, `SetRegistryClassIdBin` `0x0ffc0`):
//!   `DWORD WINAPI DhcpHandlePnPEvent(DWORD Flags, DWORD Caller, LPWSTR AdapterName,
//!   PDHCP_PNP_CHANGE Changes, LPVOID Reserved)`.
//!   Requires `Flags == 0`, `Caller == 1`, `Reserved == NULL`, non-null `Changes`
//!   (`Version == 0`, else `ERROR_NOT_SUPPORTED`), administrative / Network
//!   Configuration Operators guest authorization (`ERROR_ACCESS_DENIED` for
//!   standard/anonymous callers), and an existing adapter. When
//!   `ClassIdChanged != 0`, converts `DhcpClassId` (`REG_SZ`) to
//!   `DhcpClassIdBin` (`REG_BINARY`) under the guest interface registry key;
//!   refreshes per-adapter backing, wakes param-change waiters via resolved
//!   `Arc<Event>` references, and posts connection-state transition events
//!   (`DHCP_DISABLED` / `DHCP_ENABLED` on `EnableDHCP` transitions +
//!   `LEASE_CHANGED`) with zero wire operations.
//! - `DhcpSetMSFTVendorSpecificOptions` (ord #60, RVA `0xc920`;
//!   `dhcpcore!RpcSrvSetMSFTVendorSpecificOptions` `0x2e790`,
//!   `SetMSFTVendorSpecificOptions` `0x3ff00`, `GetCurrentMessageSize` `0x3e988`):
//!   `DWORD WINAPI DhcpSetMSFTVendorSpecificOptions(DWORD Flags, LPWSTR AdapterName,
//!   PDHCPCAPI_CLASSID ClassId, PDHCPCAPI_PARAMS_ARRAY Params, PDWORD RemainingSize)`.
//!   `Flags`: `1` (set/upsert, requires admin/NetOps), `2` (query remaining
//!   bytes out of `0x1000`, requires authenticated caller), `3` (delete,
//!   requires admin/NetOps). Rejects option `0xdc` (`220`) with
//!   `ERROR_NOT_SUPPORTED`. Consumes the adapter's active `DhcpClassId` /
//!   `DhcpClassIdBin` (Option 77) and per-adapter vendor options, enforcing the
//!   `0x1000`-byte DHCPv4 message budget atomically on `SET`.
//! - `DhcpGetDhcpServicedConnctions` (historical XP/2003 export spelling in
//!   `db/wine12_exports.tsv`) / `DhcpGetDhcpServicedConnections` (Win10 ord #23,
//!   RVA `0x25b0`; `dhcpcore!GetDhcpServicedConnections` `0x3eddc`):
//!   `DWORD WINAPI DhcpGetDhcpServicedConnctions(DWORD dwFlags,
//!   LPWSTR **pppwszAdapterNames, PDWORD pdwNumAdapters)`.
//!   Requires `dwFlags == 0`, authenticated caller, enumerates genuine
//!   non-loopback IPv4 guest adapters not disabled via guest `EnableDHCP = 0`,
//!   and allocates the ProcessHeap string array + UTF-16 `{GUID}` adapter names.
//!
//! # Intentionally unresolved `db/wine12_exports.tsv` rows (9 rows)
//! - Wire DHCP protocol / host lease mutation APIs (must not send UDP wire
//!   traffic or mutate host NICs): `DhcpAcquireParameters`,
//!   `DhcpAcquireParametersByBroadcast`, `DhcpReleaseParameters`,
//!   `DhcpNotifyMediaReconnected`, `DhcpLeaseIpAddress`, `DhcpLeaseIpAddressEx`,
//!   `DhcpRenewIpAddressLeaseEx`, `DhcpReleaseIpAddressLeaseEx`.
//! - Removed legacy API lacking static retail binary/PDB or official header
//!   evidence: `DhcpQueryHWInfo`.

use super::{
    dhcp_state, enumerate_host_adapters, find_adapter, DhcpCapiClassId, DhcpCapiParams,
    DhcpCapiParamsArray, DhcpStaticRefreshParams, HostAdapterInfo, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
};
use crate::advapi32::{
    CheckTokenMembership, RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::handles::{self, Event, KObject};
use crate::kernel32::memory::{
    guest_io_accessible, read_guest_io_bytes, read_terminated_bytes, write_guest_io_bytes,
};
use crate::misc::iphlpapi::admin as net_admin;
use crate::strings::{to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::teb::{last_error, set_last_error};
use crate::types::{BOOL, DWORD, FALSE, HANDLE, LPCWSTR, LPVOID, LPWSTR};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::c_void;
use std::mem::{offset_of, size_of, MaybeUninit};
use std::ptr::{copy_nonoverlapping, null_mut, write_unaligned};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const ERROR_ACCESS_DENIED: DWORD = 5;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_INVALID_DATA: DWORD = 13;

pub const DHCP_NOTIFICATION_TYPE_DHCP_ENABLED: u16 = 0x0001;
pub const DHCP_NOTIFICATION_TYPE_MEDIA_DISCONNECTED: u16 = 0x0002;
pub const DHCP_NOTIFICATION_TYPE_DHCP_DISABLED: u16 = 0x0004;
pub const DHCP_NOTIFICATION_TYPE_LEASE_CHANGED: u16 = 0x0008;
const DHCP_NOTIFICATION_TYPE_MASK: DWORD = 0x0000_000f;
const DHCP_NOTIFICATION_BITS: [u16; 4] = [
    DHCP_NOTIFICATION_TYPE_DHCP_ENABLED,
    DHCP_NOTIFICATION_TYPE_MEDIA_DISCONNECTED,
    DHCP_NOTIFICATION_TYPE_DHCP_DISABLED,
    DHCP_NOTIFICATION_TYPE_LEASE_CHANGED,
];

const MAX_CONN_STATE_ENTRIES: usize = 256;
const MAX_QUEUED_ADAPTERS_PER_ENTRY: usize = 64;
const MAX_TOTAL_QUEUED_ADAPTERS: usize = 2048;
const MAX_ADAPTER_NAME_LEN: usize = 260;

const DHCP_CALLER_TCPUI: DWORD = 1;

const MSFT_VENDOR_FLAG_SET: DWORD = 1;
const MSFT_VENDOR_FLAG_QUERY_SIZE: DWORD = 2;
const MSFT_VENDOR_FLAG_DELETE: DWORD = 3;
const MSFT_VENDOR_FORBIDDEN_OPT: DWORD = 0x00dc; // 220 (dhcpcore 0x18003fffa)
const DHCP_MAX_MESSAGE_SIZE: usize = 0x1000; // 4096 (dhcpcore 0x18003ff6e)
const DHCP_MAX_VENDOR_OPTIONS: usize = 256;
const DHCP_MAX_CLASS_ID_BYTES: usize = 255;
const DHCP_MAX_VENDOR_OPT_DATA_BYTES: usize = 4096;
const MAX_TRACKED_ADAPTERS: usize = 64;
const MAX_CLASSES_PER_ADAPTER: usize = 32;
const MAX_VENDOR_OPTIONS_PER_ADAPTER: usize = 256;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const KEY_READ_WRITE_VALUE: u32 = KEY_QUERY_VALUE | KEY_SET_VALUE;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;

const TCPIP_INTERFACES_ROOT: &str =
    r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const REG_VAL_DHCP_CLASS_ID: &str = "DhcpClassId";
const REG_VAL_DHCP_CLASS_ID_BIN: &str = "DhcpClassIdBin";
const REG_VAL_ENABLE_DHCP: &str = "EnableDHCP";

/// `NT AUTHORITY\Authenticated Users` (`S-1-5-11`).
const SID_AUTHENTICATED_USERS: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 11, 0, 0, 0];
/// `BUILTIN\Network Configuration Operators` (`S-1-5-32-556`).
const SID_NETWORK_CONFIG_OPERATORS: [u8; 16] =
    [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 44, 2, 0, 0];

// ---------------------------------------------------------------------------
// Verified Win64 ABI structures
// ---------------------------------------------------------------------------

/// Verified from `dhcpcsvc!DhcpGetNotificationStatus` (`0x180007c88..0x180007e21`)
/// and `dhcpcore!GetNotificationStatus` (`0x18003f033..0x18003f04e`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpNotificationStatus {
    pub event_type: u16,
    pub _pad0: [u16; 3],
    pub adapter_names: *mut LPWSTR,
    pub num_adapters: DWORD,
    pub _pad1: DWORD,
}

/// Verified from `dhcpcsvc!DhcpGetNotificationStatus` (`0x180007b2b..0x180007b3d`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpNotificationStatusArray {
    pub elements: *mut DhcpNotificationStatus,
    pub num_elements: DWORD,
    pub _pad: DWORD,
}

/// Verified from `dhcpcsvc!ConvertFromBufferToClassInfo` (`0x180011fb6..0x1800120c8`)
/// and `dhcpcsvc!ConvertClassIdNameToBin` (`0x18000fc65..0x18000fca8`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpClassInfo {
    pub flags: DWORD,
    pub _pad0: DWORD,
    pub class_name: LPWSTR,
    pub class_descr: LPWSTR,
    pub class_data: *mut u8,
    pub class_data_len: DWORD,
    pub _pad1: DWORD,
}

/// Verified from `dhcpcsvc!DhcpHandlePnPEvent` (`0x18000ed08..0x18000ed34`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpPnpChange {
    pub version: DWORD,
    pub host_name_changed: BOOL,
    pub mask_changed: BOOL,
    pub gateway_changed: BOOL,
    pub class_id_changed: BOOL,
}

const _: () = {
    assert!(size_of::<DhcpNotificationStatus>() == 24);
    assert!(offset_of!(DhcpNotificationStatus, event_type) == 0);
    assert!(offset_of!(DhcpNotificationStatus, adapter_names) == 8);
    assert!(offset_of!(DhcpNotificationStatus, num_adapters) == 16);

    assert!(size_of::<DhcpNotificationStatusArray>() == 16);
    assert!(offset_of!(DhcpNotificationStatusArray, elements) == 0);
    assert!(offset_of!(DhcpNotificationStatusArray, num_elements) == 8);

    assert!(size_of::<DhcpClassInfo>() == 40);
    assert!(offset_of!(DhcpClassInfo, flags) == 0);
    assert!(offset_of!(DhcpClassInfo, class_name) == 8);
    assert!(offset_of!(DhcpClassInfo, class_descr) == 16);
    assert!(offset_of!(DhcpClassInfo, class_data) == 24);
    assert!(offset_of!(DhcpClassInfo, class_data_len) == 32);

    assert!(size_of::<DhcpPnpChange>() == 20);
    assert!(offset_of!(DhcpPnpChange, version) == 0);
    assert!(offset_of!(DhcpPnpChange, class_id_changed) == 16);
};

// ---------------------------------------------------------------------------
// RAII helpers & effective guest token authorization
// ---------------------------------------------------------------------------

struct RestoreLastError(u32);

impl RestoreLastError {
    fn capture() -> Self {
        Self(last_error())
    }
}

impl Drop for RestoreLastError {
    fn drop(&mut self) {
        set_last_error(self.0);
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

unsafe fn check_token_sid(sid: &[u8]) -> bool {
    let _restore = RestoreLastError::capture();
    let mut member: BOOL = FALSE;
    CheckTokenMembership(null_mut(), sid.as_ptr().cast::<c_void>(), &mut member) != FALSE
        && member != FALSE
}

/// True when the effective guest security context is an administrator
/// (`BUILTIN\Administrators`, `S-1-5-32-544`) or `BUILTIN\Network Configuration
/// Operators` (`S-1-5-32-556`). Preserves thread `LastError`.
unsafe fn is_guest_dhcp_admin() -> bool {
    let _restore = RestoreLastError::capture();
    net_admin::can_write() || check_token_sid(&SID_NETWORK_CONFIG_OPERATORS)
}

/// True when the effective guest security context is an authenticated
/// (non-anonymous) guest caller. Preserves thread `LastError`.
unsafe fn is_guest_authenticated() -> bool {
    let _restore = RestoreLastError::capture();
    check_token_sid(&SID_AUTHENTICATED_USERS) || is_guest_dhcp_admin()
}

// ---------------------------------------------------------------------------
// Server-owned kernel Event + bounded connection-state notification registry
// ---------------------------------------------------------------------------

/// Server-owned reference to a named auto-reset `handles::Event`.
///
/// Holds a real `open_handles` refcount via `on_handle_open` / `on_handle_close`
/// so `OpenEventW(..., name)` continues to resolve this exact kernel event for
/// the lifetime of the registration without leaking a guest-closeable server
/// handle into the process handle table.
struct OwnedServerEvent {
    event: Arc<Event>,
}

impl OwnedServerEvent {
    fn create_with_name(name: String) -> Option<(Arc<Self>, HANDLE)> {
        let event = {
            let mut names = crate::thread::defer_lock(handles::named_objects());
            if let Some(existing) = names.get(&name) {
                if existing.has_open_handles() {
                    return None;
                }
                names.remove(&name);
            }
            let event = Arc::new(Event::new(false, false, Some(name.clone())));
            event.on_handle_open();
            names.insert(name, Arc::clone(&event) as Arc<dyn KObject>);
            event
        };
        let server_ref = Arc::new(Self {
            event: Arc::clone(&event),
        });
        // Only the client's SYNCHRONIZE handle enters the guest handle table.
        let client_ev = handles::insert(event as Arc<dyn KObject>);
        if client_ev.is_null() {
            drop(server_ref);
            return None;
        }
        Some((server_ref, client_ev))
    }

    fn create_unique() -> Result<(String, Arc<Self>, HANDLE), DWORD> {
        for _ in 0..16 {
            let name = generate_global_event_name();
            if let Some((server_ref, client_ev)) = Self::create_with_name(name.clone()) {
                return Ok((name, server_ref, client_ev));
            }
        }
        Err(ERROR_NOT_ENOUGH_MEMORY)
    }
}

impl Drop for OwnedServerEvent {
    fn drop(&mut self) {
        self.event.on_handle_close();
    }
}

static NEXT_CONN_ENTRY_ID: AtomicU64 = AtomicU64::new(1);

struct ConnStateEntry {
    id: u64,
    event_name: String,
    event_type: u16,
    server_event: Arc<OwnedServerEvent>,
    pending_adapters: VecDeque<String>,
}

#[derive(Default)]
struct ConnStateRegistry {
    entries: Vec<ConnStateEntry>,
    total_queued_adapters: usize,
}

impl ConnStateRegistry {
    fn enqueue_adapter(&mut self, event_type: u16, adapter_name: &str) -> Vec<Arc<Event>> {
        if adapter_name.is_empty() || adapter_name.len() > MAX_ADAPTER_NAME_LEN {
            return Vec::new();
        }
        let mut to_signal: Vec<Arc<Event>> = Vec::new();
        for entry in &mut self.entries {
            if entry.event_type != event_type {
                continue;
            }
            let already_queued = entry
                .pending_adapters
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(adapter_name));
            if !already_queued {
                if entry.pending_adapters.len() >= MAX_QUEUED_ADAPTERS_PER_ENTRY
                    && entry.pending_adapters.pop_front().is_some()
                {
                    self.total_queued_adapters = self.total_queued_adapters.saturating_sub(1);
                }
                if self.total_queued_adapters < MAX_TOTAL_QUEUED_ADAPTERS {
                    entry.pending_adapters.push_back(adapter_name.to_string());
                    self.total_queued_adapters += 1;
                } else if entry.pending_adapters.pop_front().is_some() {
                    entry.pending_adapters.push_back(adapter_name.to_string());
                }
            }
            let ev = &entry.server_event.event;
            if !to_signal.iter().any(|x| x.obj_id() == ev.obj_id()) {
                to_signal.push(Arc::clone(ev));
            }
        }
        to_signal
    }

    fn restore_taken(&mut self, taken: Vec<(u64, u16, VecDeque<String>)>) {
        for (id, _, old_adapters) in taken {
            if old_adapters.is_empty() {
                continue;
            }
            let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
                // Entry was deregistered while caller allocated/wrote: discard.
                continue;
            };
            let current = std::mem::take(&mut entry.pending_adapters);
            self.total_queued_adapters = self.total_queued_adapters.saturating_sub(current.len());

            let mut merged: VecDeque<String> = VecDeque::new();
            for name in old_adapters.into_iter().chain(current.into_iter()) {
                if merged.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                    continue;
                }
                if merged.len() >= MAX_QUEUED_ADAPTERS_PER_ENTRY {
                    let _ = merged.pop_front();
                }
                if self.total_queued_adapters + merged.len() < MAX_TOTAL_QUEUED_ADAPTERS {
                    merged.push_back(name);
                } else if merged.pop_front().is_some() {
                    merged.push_back(name);
                }
            }
            self.total_queued_adapters += merged.len();
            entry.pending_adapters = merged;
        }
    }
}

fn conn_state_registry() -> &'static Mutex<ConnStateRegistry> {
    static REG: OnceLock<Mutex<ConnStateRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(ConnStateRegistry::default()))
}

// ---------------------------------------------------------------------------
// Unified per-adapter backing (class state, DHCP enablement, vendor options)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct AdapterClassState {
    name: String,
    data: Vec<u8>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct AdapterOptionKey {
    class_id: Vec<u8>,
    option_id: DWORD,
    is_vendor: bool,
}

#[derive(Clone, Debug, Default)]
struct AdapterBacking {
    active_class: Option<AdapterClassState>,
    dhcp_enabled: Option<bool>,
    vendor_options: BTreeMap<AdapterOptionKey, Vec<u8>>,
}

impl AdapterBacking {
    fn distinct_non_empty_classes(options: &BTreeMap<AdapterOptionKey, Vec<u8>>) -> usize {
        options
            .keys()
            .filter(|k| !k.class_id.is_empty())
            .map(|k| k.class_id.as_slice())
            .collect::<BTreeSet<&[u8]>>()
            .len()
    }

    /// Collects effective outgoing options for this adapter.
    ///
    /// - When `explicit_class` is `Some(c)`: returns options explicitly scoped
    ///   to `c`.
    /// - When `explicit_class` is `None`: uses `effective_class` (from the
    ///   adapter's active `DhcpClassId` / `DhcpClassIdBin`), returning options
    ///   scoped to `effective_class` plus any unclassed (`[]`) defaults not
    ///   overridden by the active class.
    fn collect_options_for_class(
        options: &BTreeMap<AdapterOptionKey, Vec<u8>>,
        explicit_class: Option<&[u8]>,
        effective_class: &[u8],
    ) -> Vec<(DWORD, bool, Vec<u8>)> {
        let mut selected: BTreeMap<(DWORD, bool), Vec<u8>> = BTreeMap::new();
        match explicit_class {
            Some(cls) => {
                for (k, data) in options {
                    if k.class_id.as_slice() == cls {
                        selected.insert((k.option_id, k.is_vendor), data.clone());
                    }
                }
            }
            None => {
                for (k, data) in options {
                    if k.class_id.is_empty() {
                        selected.insert((k.option_id, k.is_vendor), data.clone());
                    }
                }
                if !effective_class.is_empty() {
                    for (k, data) in options {
                        if k.class_id.as_slice() == effective_class {
                            selected.insert((k.option_id, k.is_vendor), data.clone());
                        }
                    }
                }
            }
        }
        selected
            .into_iter()
            .map(|((option_id, is_vendor), data)| (option_id, is_vendor, data))
            .collect()
    }
}

fn adapter_store() -> &'static Mutex<BTreeMap<String, AdapterBacking>> {
    static STORE: OnceLock<Mutex<BTreeMap<String, AdapterBacking>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn canonical_adapter_key(adapter: &HostAdapterInfo) -> String {
    if !adapter.guid_str.is_empty() {
        adapter.guid_str.to_ascii_uppercase()
    } else {
        adapter.name.to_ascii_lowercase()
    }
}

// ---------------------------------------------------------------------------
// Safe unaligned guest memory & ProcessHeap helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a_start.saturating_add(a_len);
    let b_end = b_start.saturating_add(b_len);
    a_start < b_end && b_start < a_end
}

fn check_writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && guest_io_accessible(ptr as usize, size_of::<T>(), true)
}

fn check_writable_bytes(ptr: *mut u8, len: usize) -> bool {
    len == 0 || (!ptr.is_null() && guest_io_accessible(ptr as usize, len, true))
}

pub(super) unsafe fn read_struct_checked<T: Copy>(ptr: *const T) -> Result<T, DWORD> {
    if ptr.is_null() || !guest_io_accessible(ptr as usize, size_of::<T>(), false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut slot = MaybeUninit::<T>::zeroed();
    let dst = std::slice::from_raw_parts_mut(slot.as_mut_ptr().cast::<u8>(), size_of::<T>());
    read_guest_io_bytes(ptr.cast::<u8>(), dst).map_err(|_| ERROR_INVALID_PARAMETER)?;
    Ok(slot.assume_init())
}

unsafe fn write_struct_checked<T: Copy>(ptr: *mut T, val: T) -> Result<(), DWORD> {
    if ptr.is_null() || !guest_io_accessible(ptr as usize, size_of::<T>(), true) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let src = std::slice::from_raw_parts((&val as *const T).cast::<u8>(), size_of::<T>());
    write_guest_io_bytes(ptr.cast::<u8>(), src).map_err(|_| ERROR_INVALID_PARAMETER)
}

unsafe fn write_bytes_checked(dst: *mut u8, src: &[u8]) -> Result<(), DWORD> {
    if src.is_empty() {
        return Ok(());
    }
    if dst.is_null() || !guest_io_accessible(dst as usize, src.len(), true) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    write_guest_io_bytes(dst, src).map_err(|_| ERROR_INVALID_PARAMETER)
}

unsafe fn read_bytes_checked(ptr: *const u8, len: usize) -> Result<Vec<u8>, DWORD> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() || !guest_io_accessible(ptr as usize, len, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = vec![0u8; len];
    read_guest_io_bytes(ptr, &mut out).map_err(|_| ERROR_INVALID_PARAMETER)?;
    Ok(out)
}

pub(super) unsafe fn read_wide_checked(ptr: LPCWSTR) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, DEFAULT_MAX_STR_LEN)
        .map_err(|_| ERROR_INVALID_PARAMETER)?;
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&words))
}

unsafe fn alloc_process_zeroed(bytes: usize) -> *mut u8 {
    crate::heap::alloc(bytes, true).cast::<u8>()
}

unsafe fn alloc_process_wide_z(s: &str) -> Option<LPWSTR> {
    let wide = to_wide_z(s);
    let byte_len = wide.len().checked_mul(size_of::<u16>())?;
    let mem = alloc_process_zeroed(byte_len);
    if mem.is_null() {
        return None;
    }
    copy_nonoverlapping(wide.as_ptr().cast::<u8>(), mem, byte_len);
    Some(mem.cast::<u16>())
}

fn generate_global_event_name() -> String {
    let mut raw = [0u8; 16];
    unsafe {
        libc::arc4random_buf(raw.as_mut_ptr().cast::<c_void>(), raw.len());
    }
    // RFC 4122 UUID version 4, variant 1.
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    format!(
        "Global\\{:08x}-{:04x}-{:04x}-{:04x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]),
        u16::from_be_bytes([raw[4], raw[5]]),
        u16::from_be_bytes([raw[6], raw[7]]),
        u16::from_be_bytes([raw[8], raw[9]]),
        raw[10],
        raw[11],
        raw[12],
        raw[13],
        raw[14],
        raw[15],
    )
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Queues `adapter_name` onto every connection-state notification registration
/// matching `event_type` and signals the associated kernel `Event` objects
/// outside the registry lock (mirroring `dhcpcore!SetEventNotification`
/// `0x1800051b8`).
pub(super) unsafe fn post_connection_state_event(event_type: u16, adapter_name: &str) {
    let to_signal = {
        let mut reg = conn_state_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.enqueue_adapter(event_type, adapter_name)
    };
    for ev in to_signal {
        ev.set();
    }
}

// ---------------------------------------------------------------------------
// Guest registry helpers (HKLM\...\Tcpip\Parameters\Interfaces\<adapter>)
// ---------------------------------------------------------------------------

fn interface_key_candidates<'a>(
    caller_key: &'a str,
    guid_str: &'a str,
    os_name: &'a str,
) -> Vec<&'a str> {
    let mut candidates: Vec<&'a str> = Vec::with_capacity(3);
    for c in [caller_key, guid_str, os_name] {
        if !c.is_empty() && !candidates.iter().any(|x| x.eq_ignore_ascii_case(c)) {
            candidates.push(c);
        }
    }
    candidates
}

unsafe fn open_interface_key(adapter_key: &str, sam: u32) -> Result<Option<RegKeyGuard>, DWORD> {
    let _restore = RestoreLastError::capture();
    let subkey = format!("{TCPIP_INTERFACES_ROOT}\\{adapter_key}");
    let subkey_w = to_wide_z(&subkey);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr(), 0, sam, &mut hkey);
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    if hkey.is_null() {
        return Ok(None);
    }
    Ok(Some(RegKeyGuard(hkey)))
}

unsafe fn query_reg_value_raw(hkey: HANDLE, val_name: &str) -> Result<Option<(u32, Vec<u8>)>, DWORD> {
    let _restore = RestoreLastError::capture();
    let val_w = to_wide_z(val_name);
    let mut ty: DWORD = 0;
    let mut len: DWORD = 0;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut len,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    if len == 0 {
        return Ok(Some((ty, Vec::new())));
    }
    // Bound registry reads for DHCP class/enablement values to avoid huge allocations.
    const MAX_REG_VALUE_BYTES: usize = 65_536;
    if (len as usize) > MAX_REG_VALUE_BYTES {
        return Err(ERROR_INVALID_DATA);
    }
    let mut buf = vec![0u8; len as usize];
    let mut actual = len;
    let mut actual_ty: DWORD = 0;
    let rc2 = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut actual_ty,
        buf.as_mut_ptr(),
        &mut actual,
    );
    if rc2 != ERROR_SUCCESS {
        return Err(rc2);
    }
    buf.truncate((actual as usize).min(buf.len()));
    Ok(Some((actual_ty, buf)))
}

fn decode_reg_sz(bytes: &[u8]) -> String {
    let mut words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while words.last() == Some(&0) {
        words.pop();
    }
    String::from_utf16_lossy(&words)
}

/// Checks whether guest registry explicitly disables DHCP (`EnableDHCP == 0`)
/// for the adapter under any of its interface registry keys.
unsafe fn is_dhcp_explicitly_disabled(caller_key: &str, guid_str: &str, os_name: &str) -> bool {
    for key in interface_key_candidates(caller_key, guid_str, os_name) {
        let Ok(Some(guard)) = open_interface_key(key, KEY_QUERY_VALUE) else {
            continue;
        };
        if let Ok(Some((ty, raw))) = query_reg_value_raw(guard.0, REG_VAL_ENABLE_DHCP) {
            if ty == REG_DWORD && raw.len() >= 4 {
                let val = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                return val == 0;
            }
        }
    }
    false
}

/// Reads genuine local class configuration (`DhcpClassId` / `DhcpClassIdBin`)
/// from the guest interface registry key, enforcing the DHCP Option 77 255-byte
/// wire cap.
unsafe fn read_local_adapter_class(
    caller_key: &str,
    guid_str: &str,
    os_name: &str,
) -> Option<AdapterClassState> {
    for key in interface_key_candidates(caller_key, guid_str, os_name) {
        let Ok(Some(guard)) = open_interface_key(key, KEY_QUERY_VALUE) else {
            continue;
        };
        let name_opt = query_reg_value_raw(guard.0, REG_VAL_DHCP_CLASS_ID)
            .ok()
            .flatten()
            .and_then(|(ty, raw)| (ty == REG_SZ).then(|| decode_reg_sz(&raw)))
            .map(|s| truncate_utf8_bytes(&s, DHCP_MAX_CLASS_ID_BYTES).to_string())
            .filter(|s| !s.is_empty());
        let bin_opt = query_reg_value_raw(guard.0, REG_VAL_DHCP_CLASS_ID_BIN)
            .ok()
            .flatten()
            .and_then(|(ty, mut raw)| {
                if ty == REG_BINARY {
                    raw.truncate(DHCP_MAX_CLASS_ID_BYTES);
                    Some(raw)
                } else {
                    None
                }
            })
            .filter(|b| !b.is_empty());

        match (name_opt, bin_opt) {
            (Some(name), Some(data)) => return Some(AdapterClassState { name, data }),
            (Some(name), None) => {
                let data = name.as_bytes().to_vec();
                return Some(AdapterClassState { name, data });
            }
            (None, Some(data)) => {
                let name = String::from_utf8_lossy(&data).into_owned();
                return Some(AdapterClassState { name, data });
            }
            (None, None) => {}
        }
    }
    None
}

/// Mirrors retail `FixupDhcpClassId` (`dhcpcsvc.dll` `0x18000fe1c`): locates
/// `DhcpClassId` (`REG_SZ`) across the adapter's guest interface keys, writes
/// `DhcpClassIdBin` (`REG_BINARY`, capped to Option 77's 255-byte limit) on the
/// matching key, and clears stale `DhcpClassIdBin` values on alias keys.
unsafe fn fixup_dhcp_class_id(
    caller_key: &str,
    guid_str: &str,
    os_name: &str,
) -> Option<AdapterClassState> {
    let _restore = RestoreLastError::capture();
    let candidates = interface_key_candidates(caller_key, guid_str, os_name);
    let bin_val_w = to_wide_z(REG_VAL_DHCP_CLASS_ID_BIN);
    let mut found: Option<(usize, AdapterClassState)> = None;

    for (idx, key) in candidates.iter().enumerate() {
        let Ok(Some(guard)) = open_interface_key(key, KEY_READ_WRITE_VALUE) else {
            continue;
        };
        let class_name = query_reg_value_raw(guard.0, REG_VAL_DHCP_CLASS_ID)
            .ok()
            .flatten()
            .and_then(|(ty, raw)| (ty == REG_SZ).then(|| decode_reg_sz(&raw)))
            .map(|s| truncate_utf8_bytes(&s, DHCP_MAX_CLASS_ID_BYTES).to_string())
            .filter(|s| !s.is_empty());

        if let Some(name) = class_name {
            let data = name.as_bytes().to_vec();
            let _ = RegSetValueExW(
                guard.0,
                bin_val_w.as_ptr(),
                0,
                REG_BINARY,
                data.as_ptr(),
                data.len() as DWORD,
            );
            found = Some((idx, AdapterClassState { name, data }));
            break;
        }
    }

    // Clear stale DhcpClassIdBin on any other alias keys (or all keys if removed).
    for (idx, key) in candidates.iter().enumerate() {
        if found.as_ref().is_some_and(|(hit, _)| *hit == idx) {
            continue;
        }
        if let Ok(Some(guard)) = open_interface_key(key, KEY_READ_WRITE_VALUE) {
            let _ = RegDeleteValueW(guard.0, bin_val_w.as_ptr());
        }
    }

    found.map(|(_, state)| state)
}

/// Synchronizes the canonical per-adapter backing's `active_class` from the
/// guest interface registry and returns the resolved class state.
unsafe fn sync_adapter_class(
    caller_key: &str,
    adapter: &HostAdapterInfo,
) -> Option<AdapterClassState> {
    let current = read_local_adapter_class(caller_key, &adapter.guid_str, &adapter.name);
    let key = canonical_adapter_key(adapter);
    let mut store = adapter_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(backing) = store.get_mut(&key) {
        backing.active_class = current.clone();
    } else if current.is_some() && store.len() < MAX_TRACKED_ADAPTERS {
        store.insert(
            key,
            AdapterBacking {
                active_class: current.clone(),
                dhcp_enabled: None,
                vendor_options: BTreeMap::new(),
            },
        );
    }
    current
}

/// Resolves the adapter's active DHCP User Class (Option 77) bytes from guest
/// registry (`DhcpClassIdBin` / `DhcpClassId`) and updates per-adapter backing.
pub(super) unsafe fn resolve_adapter_class_id(
    caller_key: &str,
    adapter: &HostAdapterInfo,
) -> Option<Vec<u8>> {
    sync_adapter_class(caller_key, adapter).map(|c| c.data)
}

pub(super) unsafe fn read_class_id(class_id: *const DhcpCapiClassId) -> Result<Option<Vec<u8>>, DWORD> {
    if class_id.is_null() { return Ok(None); }
    let cid = read_struct_checked(class_id)?;
    if cid.flags != 0 || cid.n_bytes_data == 0 || cid.n_bytes_data as usize > DHCP_MAX_CLASS_ID_BYTES {
        return Err(ERROR_INVALID_PARAMETER);
    }
    read_bytes_checked(cid.data, cid.n_bytes_data as usize).map(Some)
}

/// Collects effective outgoing DHCP options for `adapter` under
/// `explicit_class_id` (or the adapter's active `DhcpClassIdBin` when `None`).
/// Returns `(effective_class_id, options)` where each option is
/// `(option_id, is_vendor, payload)`.
pub(super) unsafe fn collect_effective_adapter_options(
    caller_key: &str,
    adapter: &HostAdapterInfo,
    explicit_class_id: Option<&[u8]>,
) -> (Vec<u8>, Vec<(DWORD, bool, Vec<u8>)>) {
    let synced_class = sync_adapter_class(caller_key, adapter);
    let key = canonical_adapter_key(adapter);
    let store = adapter_store().lock().unwrap_or_else(|e| e.into_inner());
    match store.get(&key) {
        Some(backing) => {
            let effective_class = match explicit_class_id {
                Some(cls) => cls.to_vec(),
                None => backing
                    .active_class
                    .as_ref()
                    .map(|c| c.data.clone())
                    .unwrap_or_default(),
            };
            let options = AdapterBacking::collect_options_for_class(
                &backing.vendor_options,
                explicit_class_id,
                &effective_class,
            );
            (effective_class, options)
        }
        None => {
            let effective_class = match explicit_class_id {
                Some(cls) => cls.to_vec(),
                None => synced_class.map(|c| c.data).unwrap_or_default(),
            };
            (effective_class, Vec::new())
        }
    }
}

/// Mirrors `dhcpcore!GetCurrentMessageSize` (`0x18003e988`) to calculate the
/// serialized DHCPv4 request size including base header, standard options,
/// active/explicit Option 77 User Class, and effective outgoing MSFT vendor /
/// direct options.
fn compute_dhcp_message_size_from_options(
    has_ipv4: bool,
    effective_class: &[u8],
    options: &[(DWORD, bool, Vec<u8>)],
) -> usize {
    // 236-byte BOOTP/DHCP fixed header + 4-byte magic cookie.
    let mut size: usize = 240;
    // Option 53 (DHCP Message Type = REQUEST): 1 tag + 1 len + 1 value.
    size += 3;
    // Option 77 (User Class), if present.
    if !effective_class.is_empty() {
        size += 2 + effective_class.len().min(DHCP_MAX_CLASS_ID_BYTES);
    }
    // Option 50 (Requested IP Address), if adapter has IPv4.
    if has_ipv4 {
        size += 2 + 4;
    }
    // Option 12 (Host Name).
    let host_len = crate::config::app_config().computer_name.len().min(255);
    if host_len > 0 {
        size += 2 + host_len;
    }
    // Option 60 (Vendor Class Identifier = "MSFT 5.0").
    size += 2 + 8;

    // Effective outgoing options matching this adapter + class ID.
    let mut vendor_sub_len: usize = 0;
    for (_, is_vendor, data) in options {
        if *is_vendor {
            // Encapsulated inside Option 43 (Vendor-Specific Info): sub-tag + sub-len + data.
            vendor_sub_len = vendor_sub_len.saturating_add(2 + data.len());
        } else {
            // Direct DHCP option: tag + len + data.
            size = size.saturating_add(2 + data.len());
        }
    }
    if vendor_sub_len > 0 {
        // Option 43 wrapper (split into 255-byte chunks if needed).
        let chunks = vendor_sub_len.div_ceil(255);
        size = size.saturating_add(vendor_sub_len + chunks * 2);
    }
    // Option 255 (END marker).
    size.saturating_add(1)
}

// ---------------------------------------------------------------------------
// Exported Win64 dhcpcsvc.dll functions
// ---------------------------------------------------------------------------

/// Retail ord #44 (`DhcpRegisterConnectionStateNotification`, RVA `0x8d80`).
pub unsafe extern "win64" fn DhcpRegisterConnectionStateNotification(
    notification_type: DWORD,
    event_handle: *mut HANDLE,
    event_name_out: *mut LPWSTR,
) -> DWORD {
    if !check_writable(event_handle)
        || !check_writable(event_name_out)
        || ranges_overlap(
            event_handle as usize,
            size_of::<HANDLE>(),
            event_name_out as usize,
            size_of::<LPWSTR>(),
        )
        || (notification_type & DHCP_NOTIFICATION_TYPE_MASK) == 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !is_guest_authenticated() {
        return ERROR_ACCESS_DENIED;
    }

    let bit_count = DHCP_NOTIFICATION_BITS
        .iter()
        .filter(|&&bit| (notification_type & u32::from(bit)) != 0)
        .count();

    {
        let reg = conn_state_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if reg.entries.len().saturating_add(bit_count) > MAX_CONN_STATE_ENTRIES {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
    }

    let (name, server_ref, client_ev) = match OwnedServerEvent::create_unique() {
        Ok(created) => created,
        Err(rc) => return rc,
    };

    // Client side allocates caller-owned UTF-16 event name on ProcessHeap (`DhcpAlloc`).
    let Some(name_ptr) = alloc_process_wide_z(&name) else {
        let _ = handles::close(client_ev);
        drop(server_ref);
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let mut inserted_ids: Vec<u64> = Vec::with_capacity(bit_count);
    {
        let mut reg = conn_state_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if reg.entries.len().saturating_add(bit_count) > MAX_CONN_STATE_ENTRIES {
            drop(reg);
            crate::heap::free(name_ptr.cast());
            let _ = handles::close(client_ev);
            drop(server_ref);
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        for bit in DHCP_NOTIFICATION_BITS {
            if (notification_type & u32::from(bit)) != 0 {
                let id = NEXT_CONN_ENTRY_ID.fetch_add(1, Ordering::Relaxed);
                inserted_ids.push(id);
                reg.entries.push(ConnStateEntry {
                    id,
                    event_name: name.clone(),
                    event_type: bit,
                    server_event: Arc::clone(&server_ref),
                    pending_adapters: VecDeque::new(),
                });
            }
        }
    }

    if write_struct_checked(event_handle, client_ev).is_err()
        || write_struct_checked(event_name_out, name_ptr).is_err()
    {
        let removed_refs: Vec<Arc<OwnedServerEvent>> = {
            let mut reg = conn_state_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut refs = Vec::new();
            let reg = &mut *reg;
            reg.entries.retain(|e| {
                if inserted_ids.contains(&e.id) {
                    reg.total_queued_adapters =
                        reg.total_queued_adapters.saturating_sub(e.pending_adapters.len());
                    refs.push(Arc::clone(&e.server_event));
                    false
                } else {
                    true
                }
            });
            refs
        };
        drop(removed_refs);
        crate::heap::free(name_ptr.cast());
        let _ = handles::close(client_ev);
        drop(server_ref);
        return ERROR_INVALID_PARAMETER;
    }

    ERROR_SUCCESS
}

/// Retail ord #6 (`DhcpDeRegisterConnectionStateNotification`, RVA `0x6280`).
pub unsafe extern "win64" fn DhcpDeRegisterConnectionStateNotification(
    notification_type: DWORD,
    event_name: LPWSTR,
) -> DWORD {
    if (notification_type & DHCP_NOTIFICATION_TYPE_MASK) == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(name) = read_wide_checked(event_name as LPCWSTR) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    if !is_guest_authenticated() {
        return ERROR_ACCESS_DENIED;
    }

    let (removed_any, removed_refs): (bool, Vec<Arc<OwnedServerEvent>>) = {
        let mut reg = conn_state_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut removed = false;
        let mut refs: Vec<Arc<OwnedServerEvent>> = Vec::new();
        let mut drained_adapters = 0usize;
        reg.entries.retain(|entry| {
            let matches = entry.event_name == name
                && (u32::from(entry.event_type) & notification_type) != 0;
            if matches {
                removed = true;
                drained_adapters += entry.pending_adapters.len();
                refs.push(Arc::clone(&entry.server_event));
                false
            } else {
                true
            }
        });
        reg.total_queued_adapters = reg.total_queued_adapters.saturating_sub(drained_adapters);
        (removed, refs)
    };

    // Drop server-owned event references outside the registry lock so
    // `on_handle_close -> handles::named_objects()` never nests inside it.
    drop(removed_refs);

    if !removed_any {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

/// Retail ord #25 (`DhcpGetNotificationStatus`, RVA `0x7ad0`).
pub unsafe extern "win64" fn DhcpGetNotificationStatus(
    event_name: LPWSTR,
    status_array: *mut DhcpNotificationStatusArray,
) -> DWORD {
    let Ok(name) = read_wide_checked(event_name as LPCWSTR) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() || !check_writable(status_array) {
        return ERROR_INVALID_PARAMETER;
    }

    // Retail 0x180007b34..0x180007b3d: caller must zero status_array before calling.
    let Ok(in_arr) = read_struct_checked(status_array) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !in_arr.elements.is_null() || in_arr.num_elements != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if !is_guest_authenticated() {
        return ERROR_ACCESS_DENIED;
    }

    // Atomically take queued adapter names under lock so concurrent
    // `DhcpGetNotificationStatus` callers never duplicate-deliver or drain
    // newly arrived events, and deregistrations race cleanly.
    let taken: Vec<(u64, u16, VecDeque<String>)> = {
        let mut reg = conn_state_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let reg = &mut *reg;
        for entry in &mut reg.entries {
            if entry.event_name == name {
                let adapters = std::mem::take(&mut entry.pending_adapters);
                reg.total_queued_adapters =
                    reg.total_queued_adapters.saturating_sub(adapters.len());
                out.push((entry.id, entry.event_type, adapters));
            }
        }
        out
    };

    if taken.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }

    let rollback_taken = |taken: Vec<(u64, u16, VecDeque<String>)>| {
        let mut reg = conn_state_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.restore_taken(taken);
    };

    let Some(elems_bytes) = taken.len().checked_mul(size_of::<DhcpNotificationStatus>()) else {
        rollback_taken(taken);
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let elems_ptr = alloc_process_zeroed(elems_bytes).cast::<DhcpNotificationStatus>();
    if elems_ptr.is_null() {
        rollback_taken(taken);
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let mut alloc_ptrs: Vec<*mut c_void> = Vec::new();
    for (idx, (_, event_type, adapters)) in taken.iter().enumerate() {
        let (adapter_names_ptr, num_adapters) = if adapters.is_empty() {
            (null_mut(), 0 as DWORD)
        } else {
            let Some(arr_bytes) = adapters.len().checked_mul(size_of::<LPWSTR>()) else {
                for p in alloc_ptrs {
                    crate::heap::free(p);
                }
                crate::heap::free(elems_ptr.cast());
                rollback_taken(taken);
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            let arr_ptr = alloc_process_zeroed(arr_bytes).cast::<LPWSTR>();
            if arr_ptr.is_null() {
                for p in alloc_ptrs {
                    crate::heap::free(p);
                }
                crate::heap::free(elems_ptr.cast());
                rollback_taken(taken);
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            alloc_ptrs.push(arr_ptr.cast());

            for (j, adapter_str) in adapters.iter().enumerate() {
                let Some(str_ptr) = alloc_process_wide_z(adapter_str) else {
                    for p in alloc_ptrs {
                        crate::heap::free(p);
                    }
                    crate::heap::free(elems_ptr.cast());
                    rollback_taken(taken);
                    return ERROR_NOT_ENOUGH_MEMORY;
                };
                alloc_ptrs.push(str_ptr.cast());
                write_unaligned(arr_ptr.add(j), str_ptr);
            }
            (arr_ptr, adapters.len() as DWORD)
        };

        write_unaligned(
            elems_ptr.add(idx),
            DhcpNotificationStatus {
                event_type: *event_type,
                _pad0: [0; 3],
                adapter_names: adapter_names_ptr,
                num_adapters,
                _pad1: 0,
            },
        );
    }

    let num_elements = taken.len() as DWORD;
    if write_struct_checked(
        status_array,
        DhcpNotificationStatusArray {
            elements: elems_ptr,
            num_elements,
            _pad: 0,
        },
    )
    .is_err()
    {
        for p in alloc_ptrs {
            crate::heap::free(p);
        }
        crate::heap::free(elems_ptr.cast());
        rollback_taken(taken);
        return ERROR_INVALID_PARAMETER;
    }

    ERROR_SUCCESS
}

/// Retail ord #13 (`DhcpEnumClasses`, RVA `0xe9c0`).
pub unsafe extern "win64" fn DhcpEnumClasses(
    flags: DWORD,
    adapter_name: LPWSTR,
    size: *mut DWORD,
    class_info_array: *mut c_void,
) -> DWORD {
    if flags != 0 || !check_writable(size) {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(adapter_str) = read_wide_checked(adapter_name as LPCWSTR) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(caller_bytes) = read_struct_checked(size) else {
        return ERROR_INVALID_PARAMETER;
    };
    // Retail 0x18000ea44: NULL buffer with non-zero *Size -> ERROR_INVALID_DATA (13).
    if class_info_array.is_null() && caller_bytes != 0 {
        return ERROR_INVALID_DATA;
    }
    if !class_info_array.is_null()
        && caller_bytes > 0
        && (!check_writable_bytes(class_info_array.cast::<u8>(), caller_bytes as usize)
            || ranges_overlap(
                size as usize,
                size_of::<DWORD>(),
                class_info_array as usize,
                caller_bytes as usize,
            ))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let trimmed = adapter_str.trim();
    if trimmed.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    if !is_guest_authenticated() {
        return ERROR_ACCESS_DENIED;
    }
    let Some(adapter) = find_adapter(trimmed) else {
        return ERROR_FILE_NOT_FOUND;
    };

    let Some(AdapterClassState {
        name: class_name,
        data: class_data,
    }) = sync_adapter_class(trimmed, &adapter)
    else {
        return write_struct_checked(size, 0 as DWORD)
            .map(|()| ERROR_SUCCESS)
            .unwrap_or(ERROR_INVALID_PARAMETER);
    };

    // Pack using exact retail `ConvertFromBufferToClassInfo` (`0x180011fb6..0x1800120c8`)
    // sizing: count * 40 + align4(data.len()) + (name_wchars + 1) * 2 + 2 (empty descr NUL).
    let name_w = to_wide_z(&class_name);
    let data_padded = (class_data.len().saturating_add(3)) & !3;
    let Some(name_bytes) = name_w.len().checked_mul(size_of::<u16>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(required) = size_of::<DhcpClassInfo>()
        .checked_add(data_padded)
        .and_then(|v| v.checked_add(name_bytes))
        .and_then(|v| v.checked_add(size_of::<u16>()))
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if required > u32::MAX as usize {
        return ERROR_INVALID_PARAMETER;
    }

    if (caller_bytes as usize) < required || class_info_array.is_null() {
        return write_struct_checked(size, required as DWORD)
            .map(|()| ERROR_MORE_DATA)
            .unwrap_or(ERROR_INVALID_PARAMETER);
    }

    let base = class_info_array.cast::<u8>();
    let mut packed = vec![0u8; required];
    let data_off = size_of::<DhcpClassInfo>();
    if !class_data.is_empty() {
        packed[data_off..data_off + class_data.len()].copy_from_slice(&class_data);
    }
    let name_off = data_off + data_padded;
    let name_raw = std::slice::from_raw_parts(name_w.as_ptr().cast::<u8>(), name_bytes);
    packed[name_off..name_off + name_bytes].copy_from_slice(name_raw);
    // Retail 0x180012081 & 0x1800120bd: empty description sets ClassDescr = NULL and writes NUL
    // (already zeroed in `packed`).

    let info = DhcpClassInfo {
        flags: 0,
        _pad0: 0,
        class_name: base.add(name_off).cast::<u16>(),
        class_descr: null_mut(),
        class_data: base.add(data_off),
        class_data_len: class_data.len() as DWORD,
        _pad1: 0,
    };
    let info_bytes = std::slice::from_raw_parts(
        (&info as *const DhcpClassInfo).cast::<u8>(),
        size_of::<DhcpClassInfo>(),
    );
    packed[..size_of::<DhcpClassInfo>()].copy_from_slice(info_bytes);

    if let Err(rc) = write_bytes_checked(base, &packed) {
        return rc;
    }
    if let Err(rc) = write_struct_checked(size, 1 as DWORD) {
        return rc;
    }
    ERROR_SUCCESS
}

/// Retail ord #31 (`DhcpHandlePnPEvent`, RVA `0xeca0`).
pub unsafe extern "win64" fn DhcpHandlePnPEvent(
    flags: DWORD,
    caller: DWORD,
    adapter_name: LPWSTR,
    changes_ptr: *const DhcpPnpChange,
    reserved: LPVOID,
) -> DWORD {
    if flags != 0 || caller != DHCP_CALLER_TCPUI || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(changes) = read_struct_checked(changes_ptr) else {
        return ERROR_INVALID_PARAMETER;
    };
    // Retail 0x18000ed0d..0x18000ecf2: Version > 0 returns ERROR_NOT_SUPPORTED (50).
    if changes.version > 0 {
        return ERROR_NOT_SUPPORTED;
    }
    let Ok(adapter_str) = read_wide_checked(adapter_name as LPCWSTR) else {
        return ERROR_INVALID_PARAMETER;
    };
    let trimmed = adapter_str.trim();
    if trimmed.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    // Privileged DHCP interface configuration refresh requires Administrators
    // or Network Configuration Operators authorization.
    if !is_guest_dhcp_admin() {
        return ERROR_ACCESS_DENIED;
    }
    let Some(adapter) = find_adapter(trimmed) else {
        return ERROR_FILE_NOT_FOUND;
    };

    let active_class = if changes.class_id_changed != 0 {
        fixup_dhcp_class_id(trimmed, &adapter.guid_str, &adapter.name)
    } else {
        read_local_adapter_class(trimmed, &adapter.guid_str, &adapter.name)
    };
    let current_enabled = !is_dhcp_explicitly_disabled(trimmed, &adapter.guid_str, &adapter.name);

    let rc = DhcpStaticRefreshParams(adapter_name as LPCWSTR);
    if rc != ERROR_SUCCESS {
        return rc;
    }

    // Update canonical per-adapter backing and detect EnableDHCP transitions.
    let prev_enabled: Option<bool> = {
        let key = canonical_adapter_key(&adapter);
        let mut store = adapter_store().lock().unwrap_or_else(|e| e.into_inner());
        if !store.contains_key(&key) && store.len() >= MAX_TRACKED_ADAPTERS {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let backing = store.entry(key).or_default();
        let prev = backing.dhcp_enabled;
        backing.active_class = active_class;
        backing.dhcp_enabled = Some(current_enabled);
        prev
    };

    // Resolve live param-change Event objects under `dhcp_state()` lock so a
    // concurrent `DhcpDeRegisterParamChange` / `CloseHandle` can never cause us
    // to signal a closed or reused handle slot.
    let param_events: Vec<Arc<Event>> = {
        let st = dhcp_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut events = Vec::new();
        for (&h, reg) in &st.registrations {
            let matches = match &reg.adapter {
                None => true,
                Some(a) => {
                    a.eq_ignore_ascii_case(&adapter.name)
                        || a.eq_ignore_ascii_case(&adapter.guid_str)
                }
            };
            if matches {
                if let Some(ev) = handles::get_as::<Event>(h as HANDLE) {
                    if !events.iter().any(|x: &Arc<Event>| x.obj_id() == ev.obj_id()) {
                        events.push(ev);
                    }
                }
            }
        }
        events
    };
    for ev in param_events {
        ev.set();
    }

    // Post connection-state transition events for registered listeners.
    if !current_enabled && prev_enabled != Some(false) {
        post_connection_state_event(DHCP_NOTIFICATION_TYPE_DHCP_DISABLED, &adapter.name);
    } else if current_enabled && prev_enabled == Some(false) {
        post_connection_state_event(DHCP_NOTIFICATION_TYPE_DHCP_ENABLED, &adapter.name);
    }
    post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, &adapter.name);
    ERROR_SUCCESS
}

/// Retail ord #60 (`DhcpSetMSFTVendorSpecificOptions`, RVA `0xc920`).
pub unsafe extern "win64" fn DhcpSetMSFTVendorSpecificOptions(
    flags: DWORD,
    adapter_name: LPWSTR,
    class_id: *const DhcpCapiClassId,
    params_arr: *const DhcpCapiParamsArray,
    remaining_size: *mut DWORD,
) -> DWORD {
    if !(MSFT_VENDOR_FLAG_SET..=MSFT_VENDOR_FLAG_DELETE).contains(&flags) {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(adapter_str) = read_wide_checked(adapter_name as LPCWSTR) else {
        return ERROR_INVALID_PARAMETER;
    };
    let trimmed = adapter_str.trim();
    if trimmed.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }

    // Validate optional ClassId (`dhcpcsvc` 0x18000c9f4..0x18000ca0b).
    let explicit_class = match read_class_id(class_id) {
        Ok(class) => class,
        Err(rc) => return rc,
    };

    // Validate Params array (`dhcpcsvc` 0x18000ca0d..0x18000ca1c).
    let Ok(arr) = read_struct_checked(params_arr) else {
        return ERROR_INVALID_PARAMETER;
    };
    if flags != MSFT_VENDOR_FLAG_QUERY_SIZE
        && (arr.n_params == 0
            || arr.params.is_null()
            || (arr.n_params as usize) > DHCP_MAX_VENDOR_OPTIONS)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if flags == MSFT_VENDOR_FLAG_QUERY_SIZE {
        if !check_writable(remaining_size) {
            return ERROR_INVALID_PARAMETER;
        }
    } else if !remaining_size.is_null() && !check_writable(remaining_size) {
        return ERROR_INVALID_PARAMETER;
    }

    let mut parsed: Vec<(DWORD, bool, Vec<u8>)> = Vec::new();
    if flags != MSFT_VENDOR_FLAG_QUERY_SIZE {
        let count = arr.n_params as usize;
        let Some(params_bytes) = count.checked_mul(size_of::<DhcpCapiParams>()) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !guest_io_accessible(arr.params as usize, params_bytes, false) {
            return ERROR_INVALID_PARAMETER;
        }

        parsed.reserve(count);
        for i in 0..count {
            let Ok(p) = read_struct_checked(arr.params.add(i)) else {
                return ERROR_INVALID_PARAMETER;
            };
            if p.option_id == MSFT_VENDOR_FORBIDDEN_OPT {
                // Retail `dhcpcore!SetMSFTVendorSpecificOptions` 0x18003fffa..0x18004010b:
                // option 0xdc (220) is rejected with ERROR_NOT_SUPPORTED (50).
                return ERROR_NOT_SUPPORTED;
            }
            if p.option_id == 0 || p.option_id >= 255 {
                return ERROR_INVALID_PARAMETER;
            }
            if flags == MSFT_VENDOR_FLAG_SET {
                if p.n_bytes_data == 0
                    || p.data.is_null()
                    || (p.n_bytes_data as usize) > DHCP_MAX_VENDOR_OPT_DATA_BYTES
                {
                    return ERROR_INVALID_PARAMETER;
                }
                let Ok(bytes) = read_bytes_checked(p.data, p.n_bytes_data as usize) else {
                    return ERROR_INVALID_PARAMETER;
                };
                parsed.push((p.option_id, p.is_vendor != FALSE, bytes));
            } else {
                parsed.push((p.option_id, p.is_vendor != FALSE, Vec::new()));
            }
        }
    }

    // Enforce effective guest authorization: read-only size queries require an
    // authenticated caller; SET/DELETE mutations require Administrators or
    // Network Configuration Operators.
    if flags == MSFT_VENDOR_FLAG_QUERY_SIZE {
        if !is_guest_authenticated() {
            return ERROR_ACCESS_DENIED;
        }
    } else if !is_guest_dhcp_admin() {
        return ERROR_ACCESS_DENIED;
    }

    let Some(adapter) = find_adapter(trimmed) else {
        return ERROR_FILE_NOT_FOUND;
    };

    if flags == MSFT_VENDOR_FLAG_QUERY_SIZE {
        let (effective_class, options) =
            collect_effective_adapter_options(trimmed, &adapter, explicit_class.as_deref());
        let used = compute_dhcp_message_size_from_options(
            adapter.ipv4_addr.is_some(),
            &effective_class,
            &options,
        );
        if used >= DHCP_MAX_MESSAGE_SIZE {
            let _ = write_struct_checked(remaining_size, 0 as DWORD);
            return ERROR_MORE_DATA;
        }
        return write_struct_checked(remaining_size, (DHCP_MAX_MESSAGE_SIZE - used) as DWORD)
            .map(|()| ERROR_SUCCESS)
            .unwrap_or(ERROR_INVALID_PARAMETER);
    }

    // Sync active class outside the adapter store lock before atomic update.
    let active_class = resolve_adapter_class_id(trimmed, &adapter);
    let storage_class = explicit_class.clone().unwrap_or_default();
    let effective_class = match explicit_class.as_deref() {
        Some(cls) => cls.to_vec(),
        None => active_class.unwrap_or_default(),
    };
    let key = canonical_adapter_key(&adapter);

    let (result_rc, out_remaining) = {
        let mut store = adapter_store().lock().unwrap_or_else(|e| e.into_inner());
        if flags == MSFT_VENDOR_FLAG_SET
            && !store.contains_key(&key)
            && store.len() >= MAX_TRACKED_ADAPTERS
        {
            return ERROR_NOT_ENOUGH_MEMORY;
        }

        let current_options = store
            .get(&key)
            .map(|b| b.vendor_options.clone())
            .unwrap_or_default();
        let mut candidate = current_options.clone();

        for (option_id, is_vendor, data) in parsed {
            let opt_key = AdapterOptionKey {
                class_id: storage_class.clone(),
                option_id,
                is_vendor,
            };
            candidate.remove(&opt_key);
            if flags == MSFT_VENDOR_FLAG_SET {
                candidate.insert(opt_key, data);
            }
        }

        if flags == MSFT_VENDOR_FLAG_SET {
            if candidate.len() > MAX_VENDOR_OPTIONS_PER_ADAPTER
                || AdapterBacking::distinct_non_empty_classes(&candidate) > MAX_CLASSES_PER_ADAPTER
            {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            let cand_effective = AdapterBacking::collect_options_for_class(
                &candidate,
                explicit_class.as_deref(),
                &effective_class,
            );
            let new_size = compute_dhcp_message_size_from_options(
                adapter.ipv4_addr.is_some(),
                &effective_class,
                &cand_effective,
            );
            if new_size > DHCP_MAX_MESSAGE_SIZE {
                let cur_effective = AdapterBacking::collect_options_for_class(
                    &current_options,
                    explicit_class.as_deref(),
                    &effective_class,
                );
                let cur_size = compute_dhcp_message_size_from_options(
                    adapter.ipv4_addr.is_some(),
                    &effective_class,
                    &cur_effective,
                );
                let rem = DHCP_MAX_MESSAGE_SIZE.saturating_sub(cur_size) as DWORD;
                (ERROR_MORE_DATA, rem)
            } else {
                let backing = store.entry(key).or_default();
                backing.vendor_options = candidate;
                (ERROR_SUCCESS, (DHCP_MAX_MESSAGE_SIZE - new_size) as DWORD)
            }
        } else {
            // MSFT_VENDOR_FLAG_DELETE
            if let Some(backing) = store.get_mut(&key) {
                backing.vendor_options = candidate.clone();
            }
            let after_effective = AdapterBacking::collect_options_for_class(
                &candidate,
                explicit_class.as_deref(),
                &effective_class,
            );
            let after_size = compute_dhcp_message_size_from_options(
                adapter.ipv4_addr.is_some(),
                &effective_class,
                &after_effective,
            );
            (
                ERROR_SUCCESS,
                DHCP_MAX_MESSAGE_SIZE.saturating_sub(after_size) as DWORD,
            )
        }
    };

    if !remaining_size.is_null() {
        if let Err(rc) = write_struct_checked(remaining_size, out_remaining) {
            return rc;
        }
    }
    result_rc
}

/// Historical Windows XP/2003 export spelling (`db/wine12_exports.tsv`), identical
/// in ABI and behavior to retail Win10 ord #23 `DhcpGetDhcpServicedConnections`
/// (`0x1800025b0`; `dhcpcore!GetDhcpServicedConnections` `0x18003eddc`).
pub unsafe extern "win64" fn DhcpGetDhcpServicedConnctions(
    flags: DWORD,
    adapter_names: *mut *mut LPWSTR,
    num_adapters: *mut DWORD,
) -> DWORD {
    if flags != 0
        || !check_writable(adapter_names)
        || !check_writable(num_adapters)
        || ranges_overlap(
            adapter_names as usize,
            size_of::<*mut LPWSTR>(),
            num_adapters as usize,
            size_of::<DWORD>(),
        )
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !is_guest_authenticated() {
        return ERROR_ACCESS_DENIED;
    }

    let serviced: Vec<String> = enumerate_host_adapters()
        .into_iter()
        .filter(|a| {
            !a.is_loopback
                && a.ipv4_addr.is_some()
                && !is_dhcp_explicitly_disabled("", &a.guid_str, &a.name)
        })
        .map(|a| a.guid_str)
        .collect();

    let Some(outer_bytes) = serviced.len().checked_mul(size_of::<LPWSTR>()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let outer = alloc_process_zeroed(outer_bytes).cast::<LPWSTR>();
    if outer.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let mut allocated: Vec<LPWSTR> = Vec::with_capacity(serviced.len());
    for (i, guid) in serviced.iter().enumerate() {
        let Some(str_ptr) = alloc_process_wide_z(guid) else {
            for p in allocated {
                crate::heap::free(p.cast());
            }
            crate::heap::free(outer.cast());
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        allocated.push(str_ptr);
        write_unaligned(outer.add(i), str_ptr);
    }

    if write_struct_checked(adapter_names, outer).is_err()
        || write_struct_checked(num_adapters, serviced.len() as DWORD).is_err()
    {
        for p in allocated {
            crate::heap::free(p.cast());
        }
        crate::heap::free(outer.cast());
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

/// Retail Win10 ord #23 (`DhcpGetDhcpServicedConnections`, RVA `0x25b0`).
pub unsafe extern "win64" fn DhcpGetDhcpServicedConnections(
    flags: DWORD,
    adapter_names: *mut *mut LPWSTR,
    num_adapters: *mut DWORD,
) -> DWORD {
    DhcpGetDhcpServicedConnctions(flags, adapter_names, num_adapters)
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::{
        DhcpDeRegisterParamChange, DhcpRegisterParamChange, DHCPCAPI_REGISTER_HANDLE_EVENT,
        OPTION_MTU,
    };
    use super::*;
    use crate::advapi32::{
        test_admin_token, ImpersonateAnonymousToken, RegCreateKeyExW, RegDeleteTreeW, RevertToSelf,
    };
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, GetCurrentThread, OpenEventW, WaitForSingleObject,
    };
    use crate::types::{TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::read_unaligned;
    use std::sync::atomic::AtomicBool;

    const SYNCHRONIZE: DWORD = 0x0010_0000;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct RevertOnDrop;
    impl Drop for RevertOnDrop {
        fn drop(&mut self) {
            unsafe {
                let _ = RevertToSelf();
            }
        }
    }

    fn pick_ipv4_adapter() -> HostAdapterInfo {
        enumerate_host_adapters()
            .into_iter()
            .find(|a| a.ipv4_addr.is_some())
            .expect("expected at least one IPv4 interface")
    }

    #[test]
    fn connection_state_notification_real_event_ownership_and_deregister() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Negative validation including overlapping output pointers.
            let mut ev: HANDLE = null_mut();
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(0, &mut ev, &mut name_ptr),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRegisterConnectionStateNotification(0x10, &mut ev, &mut name_ptr),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRegisterConnectionStateNotification(1, null_mut(), &mut name_ptr),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRegisterConnectionStateNotification(1, &mut ev, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    1,
                    0x1000usize as *mut HANDLE,
                    &mut name_ptr
                ),
                ERROR_INVALID_PARAMETER
            );
            let mut overlap_buf = [0u8; 16];
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    1,
                    overlap_buf.as_mut_ptr().cast::<HANDLE>(),
                    overlap_buf.as_mut_ptr().add(4).cast::<LPWSTR>(),
                ),
                ERROR_INVALID_PARAMETER
            );

            // Server never hijacks an existing guest-created named event.
            let existing_name = "Global\\notify115-collision-guard";
            let existing_w = to_wide_z(existing_name);
            let guest_ev = CreateEventW(null_mut(), TRUE, FALSE, existing_w.as_ptr());
            assert!(!guest_ev.is_null());
            assert!(OwnedServerEvent::create_with_name(existing_name.to_string()).is_none());
            assert_eq!(CloseHandle(guest_ev), TRUE);

            // Register with unaligned output slots for bits 0x1 | 0x8.
            // Verify only 1 guest handle (client_ev) enters the handle table (zero server handle leak).
            let handles_before = handles::live_count();
            let mut ev_slab = [0xAAu8; size_of::<HANDLE>() + 2];
            let mut name_slab = [0xBBu8; size_of::<LPWSTR>() + 2];
            let ev_out = ev_slab.as_mut_ptr().add(1).cast::<HANDLE>();
            let name_out = name_slab.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    u32::from(
                        DHCP_NOTIFICATION_TYPE_DHCP_ENABLED
                            | DHCP_NOTIFICATION_TYPE_LEASE_CHANGED
                    ),
                    ev_out,
                    name_out,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(handles::live_count(), handles_before + 1);
            assert_eq!(ev_slab[0], 0xAA);
            assert_eq!(ev_slab[ev_slab.len() - 1], 0xAA);
            assert_eq!(name_slab[0], 0xBB);
            assert_eq!(name_slab[name_slab.len() - 1], 0xBB);

            ev = read_unaligned(ev_out);
            name_ptr = read_unaligned(name_out);
            assert!(!ev.is_null() && !name_ptr.is_null());
            let name_str = read_wide_checked(name_ptr as LPCWSTR).unwrap();
            assert!(name_str.starts_with("Global\\"));
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            // Closing client_ev while still registered keeps the named Event alive via
            // OwnedServerEvent; OpenEventW reopens the exact same kernel Event.
            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(handles::live_count(), handles_before);
            ev = OpenEventW(SYNCHRONIZE, FALSE, name_ptr as LPCWSTR);
            assert!(!ev.is_null());

            // Non-zero input DhcpNotificationStatusArray is rejected.
            let mut bad_arr = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 1,
                _pad: 0,
            };
            assert_eq!(
                DhcpGetNotificationStatus(name_ptr, &mut bad_arr),
                ERROR_INVALID_PARAMETER
            );

            // Unknown event name is rejected.
            let mut unknown_w = to_wide_z("Global\\nonexistent-115");
            let mut zero_arr = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(
                DhcpGetNotificationStatus(unknown_w.as_mut_ptr(), &mut zero_arr),
                ERROR_INVALID_PARAMETER
            );

            // Post a lease-change event and verify auto-reset signaling + unaligned status query.
            let adapter = pick_ipv4_adapter();
            post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, &adapter.name);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            let mut arr_slab = [0xCCu8; size_of::<DhcpNotificationStatusArray>() + 2];
            let arr_ptr = arr_slab
                .as_mut_ptr()
                .add(1)
                .cast::<DhcpNotificationStatusArray>();
            write_unaligned(
                arr_ptr,
                DhcpNotificationStatusArray {
                    elements: null_mut(),
                    num_elements: 0,
                    _pad: 0,
                },
            );
            assert_eq!(DhcpGetNotificationStatus(name_ptr, arr_ptr), ERROR_SUCCESS);
            assert_eq!(arr_slab[0], 0xCC);
            assert_eq!(arr_slab[arr_slab.len() - 1], 0xCC);

            let out_arr = read_unaligned(arr_ptr);
            assert_eq!(out_arr.num_elements, 2);
            assert!(!out_arr.elements.is_null());
            let e0 = read_unaligned(out_arr.elements);
            let e1 = read_unaligned(out_arr.elements.add(1));
            assert_eq!(e0.event_type, DHCP_NOTIFICATION_TYPE_DHCP_ENABLED);
            assert_eq!(e0.num_adapters, 0);
            assert!(e0.adapter_names.is_null());
            assert_eq!(e1.event_type, DHCP_NOTIFICATION_TYPE_LEASE_CHANGED);
            assert_eq!(e1.num_adapters, 1);
            assert!(!e1.adapter_names.is_null());
            let a0_ptr = read_unaligned(e1.adapter_names);
            assert_eq!(read_wide_checked(a0_ptr as LPCWSTR).unwrap(), adapter.name);
            crate::heap::free(a0_ptr.cast());
            crate::heap::free(e1.adapter_names.cast());
            crate::heap::free(out_arr.elements.cast());

            // Second query observes drained queue.
            let mut drained = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(
                DhcpGetNotificationStatus(name_ptr, &mut drained),
                ERROR_SUCCESS
            );
            assert_eq!(drained.num_elements, 2);
            assert_eq!(read_unaligned(drained.elements.add(1)).num_adapters, 0);
            crate::heap::free(drained.elements.cast());

            // Partial deregister removes bit 0x1, leaving 0x8 active.
            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_DHCP_ENABLED),
                    name_ptr
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_DHCP_ENABLED),
                    name_ptr
                ),
                ERROR_INVALID_PARAMETER
            );
            let mut remain = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(
                DhcpGetNotificationStatus(name_ptr, &mut remain),
                ERROR_SUCCESS
            );
            assert_eq!(remain.num_elements, 1);
            assert_eq!(
                read_unaligned(remain.elements).event_type,
                DHCP_NOTIFICATION_TYPE_LEASE_CHANGED
            );
            crate::heap::free(remain.elements.cast());

            // Deregister remaining bit 0x8 and close client handle -> named event disappears.
            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    name_ptr
                ),
                ERROR_SUCCESS
            );
            let mut gone = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(
                DhcpGetNotificationStatus(name_ptr, &mut gone),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(handles::live_count(), handles_before);
            let after_close = OpenEventW(SYNCHRONIZE, FALSE, name_ptr as LPCWSTR);
            assert!(
                after_close.is_null(),
                "named event must be unregistered once deregistered and client handle closed"
            );
            crate::heap::free(name_ptr.cast());
        }
    }

    #[test]
    fn connection_state_queue_bounds_dedup_and_registration_cap() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut ev: HANDLE = null_mut();
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    &mut ev,
                    &mut name_ptr,
                ),
                ERROR_SUCCESS
            );

            // Repeated posts for the same adapter deduplicate to 1 queued entry.
            for _ in 0..20 {
                post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, "lo0");
            }
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let mut st = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(DhcpGetNotificationStatus(name_ptr, &mut st), ERROR_SUCCESS);
            assert_eq!(st.num_elements, 1);
            let elem = read_unaligned(st.elements);
            assert_eq!(elem.num_adapters, 1);
            let s0 = read_unaligned(elem.adapter_names);
            assert_eq!(read_wide_checked(s0 as LPCWSTR).unwrap(), "lo0");
            crate::heap::free(s0.cast());
            crate::heap::free(elem.adapter_names.cast());
            crate::heap::free(st.elements.cast());

            // Flooding distinct adapter names enforces MAX_QUEUED_ADAPTERS_PER_ENTRY (keeping newest).
            let total_posts = MAX_QUEUED_ADAPTERS_PER_ENTRY + 15;
            for i in 0..total_posts {
                let if_name = format!("if{i:03}");
                post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, &if_name);
            }
            let mut st2 = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(DhcpGetNotificationStatus(name_ptr, &mut st2), ERROR_SUCCESS);
            assert_eq!(st2.num_elements, 1);
            let elem2 = read_unaligned(st2.elements);
            assert_eq!(elem2.num_adapters as usize, MAX_QUEUED_ADAPTERS_PER_ENTRY);
            let first = read_unaligned(elem2.adapter_names);
            let last = read_unaligned(elem2.adapter_names.add(MAX_QUEUED_ADAPTERS_PER_ENTRY - 1));
            assert_eq!(read_wide_checked(first as LPCWSTR).unwrap(), "if015");
            assert_eq!(
                read_wide_checked(last as LPCWSTR).unwrap(),
                format!("if{:03}", total_posts - 1)
            );
            for i in 0..MAX_QUEUED_ADAPTERS_PER_ENTRY {
                let p = read_unaligned(elem2.adapter_names.add(i));
                crate::heap::free(p.cast());
            }
            crate::heap::free(elem2.adapter_names.cast());
            crate::heap::free(st2.elements.cast());

            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    name_ptr,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CloseHandle(ev), TRUE);
            crate::heap::free(name_ptr.cast());

            // Verify global MAX_CONN_STATE_ENTRIES cap rejects overflow without leaking handles.
            let mut bulk: Vec<(HANDLE, LPWSTR)> = Vec::new();
            let cap_regs = MAX_CONN_STATE_ENTRIES / 4;
            for _ in 0..cap_regs {
                let mut h: HANDLE = null_mut();
                let mut n: LPWSTR = null_mut();
                let rc = DhcpRegisterConnectionStateNotification(
                    DHCP_NOTIFICATION_TYPE_MASK,
                    &mut h,
                    &mut n,
                );
                if rc == ERROR_SUCCESS {
                    bulk.push((h, n));
                } else {
                    assert_eq!(rc, ERROR_NOT_ENOUGH_MEMORY);
                    break;
                }
            }
            let handles_at_cap = handles::live_count();
            let mut over_h: HANDLE = null_mut();
            let mut over_n: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    DHCP_NOTIFICATION_TYPE_MASK,
                    &mut over_h,
                    &mut over_n,
                ),
                ERROR_NOT_ENOUGH_MEMORY
            );
            assert_eq!(handles::live_count(), handles_at_cap);

            for (h, n) in bulk {
                assert_eq!(
                    DhcpDeRegisterConnectionStateNotification(DHCP_NOTIFICATION_TYPE_MASK, n),
                    ERROR_SUCCESS
                );
                assert_eq!(CloseHandle(h), TRUE);
                crate::heap::free(n.cast());
            }
        }
    }

    #[test]
    fn connection_state_deregistration_and_concurrent_drain_races() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Concurrent drain + post + deregister stress test: zero handle corruption,
            //    zero duplicate deliveries of an atomically drained item.
            let mut ev: HANDLE = null_mut();
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    &mut ev,
                    &mut name_ptr,
                ),
                ERROR_SUCCESS
            );
            let ev_name = read_wide_checked(name_ptr as LPCWSTR).unwrap();

            // Post one item, drain from two threads simultaneously -> exactly 1 delivery total.
            post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, "race-if0");
            let name_a = ev_name.clone();
            let name_b = ev_name.clone();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let b1 = Arc::clone(&barrier);
            let b2 = Arc::clone(&barrier);

            fn drain_once(name: String, b: Arc<std::sync::Barrier>) -> usize {
                b.wait();
                unsafe {
                    let mut w = to_wide_z(&name);
                    let mut arr = DhcpNotificationStatusArray {
                        elements: null_mut(),
                        num_elements: 0,
                        _pad: 0,
                    };
                    if DhcpGetNotificationStatus(w.as_mut_ptr(), &mut arr) != ERROR_SUCCESS {
                        return 0;
                    }
                    let elem = read_unaligned(arr.elements);
                    let n = elem.num_adapters as usize;
                    for i in 0..n {
                        let s = read_unaligned(elem.adapter_names.add(i));
                        crate::heap::free(s.cast());
                    }
                    if !elem.adapter_names.is_null() {
                        crate::heap::free(elem.adapter_names.cast());
                    }
                    crate::heap::free(arr.elements.cast());
                    n
                }
            }

            let t1 = std::thread::spawn(move || drain_once(name_a, b1));
            let t2 = std::thread::spawn(move || drain_once(name_b, b2));
            let total = t1.join().unwrap() + t2.join().unwrap();
            assert_eq!(total, 1, "atomically drained adapter must be delivered once");

            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    name_ptr,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CloseHandle(ev), TRUE);
            crate::heap::free(name_ptr.cast());

            // 2. Concurrent post vs register/deregister churn.
            let stop = Arc::new(AtomicBool::new(false));
            let stop_poster = Arc::clone(&stop);
            let poster = std::thread::spawn(move || {
                let mut i = 0u32;
                while !stop_poster.load(Ordering::Relaxed) {
                    let name = format!("churn{}", i % 8);
                    post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, &name);
                    i = i.wrapping_add(1);
                }
            });

            for _ in 0..40 {
                let mut h: HANDLE = null_mut();
                let mut n: LPWSTR = null_mut();
                assert_eq!(
                    DhcpRegisterConnectionStateNotification(
                        u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                        &mut h,
                        &mut n,
                    ),
                    ERROR_SUCCESS
                );
                let mut arr = DhcpNotificationStatusArray {
                    elements: null_mut(),
                    num_elements: 0,
                    _pad: 0,
                };
                if DhcpGetNotificationStatus(n, &mut arr) == ERROR_SUCCESS {
                    let elem = read_unaligned(arr.elements);
                    for i in 0..(elem.num_adapters as usize) {
                        let s = read_unaligned(elem.adapter_names.add(i));
                        crate::heap::free(s.cast());
                    }
                    if !elem.adapter_names.is_null() {
                        crate::heap::free(elem.adapter_names.cast());
                    }
                    crate::heap::free(arr.elements.cast());
                }
                assert_eq!(
                    DhcpDeRegisterConnectionStateNotification(
                        u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                        n,
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(CloseHandle(h), TRUE);
                crate::heap::free(n.cast());
            }

            stop.store(true, Ordering::Relaxed);
            poster.join().unwrap();

            // 3. Rollback helper restores items only for live entry IDs and discards deregistered IDs.
            let mut rb_ev: HANDLE = null_mut();
            let mut rb_name: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    &mut rb_ev,
                    &mut rb_name,
                ),
                ERROR_SUCCESS
            );
            let rb_name_str = read_wide_checked(rb_name as LPCWSTR).unwrap();
            let live_id = {
                let reg = conn_state_registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                reg.entries
                    .iter()
                    .find(|e| e.event_name == rb_name_str)
                    .expect("expected live registration entry")
                    .id
            };
            post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, "newer-if");
            {
                let mut reg = conn_state_registry()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut old_q = VecDeque::new();
                old_q.push_back("older-if".to_string());
                let mut gone_q = VecDeque::new();
                gone_q.push_back("deregistered-if".to_string());
                reg.restore_taken(vec![
                    (live_id, DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, old_q),
                    (u64::MAX, DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, gone_q),
                ]);
            }
            let mut rb_st = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(DhcpGetNotificationStatus(rb_name, &mut rb_st), ERROR_SUCCESS);
            let rb_elem = read_unaligned(rb_st.elements);
            assert_eq!(rb_elem.num_adapters, 2);
            let first_s = read_unaligned(rb_elem.adapter_names);
            let second_s = read_unaligned(rb_elem.adapter_names.add(1));
            assert_eq!(read_wide_checked(first_s as LPCWSTR).unwrap(), "older-if");
            assert_eq!(read_wide_checked(second_s as LPCWSTR).unwrap(), "newer-if");
            crate::heap::free(first_s.cast());
            crate::heap::free(second_s.cast());
            crate::heap::free(rb_elem.adapter_names.cast());
            crate::heap::free(rb_st.elements.cast());
            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    rb_name,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CloseHandle(rb_ev), TRUE);
            crate::heap::free(rb_name.cast());
        }
    }

    #[test]
    fn guest_authorization_enforced_for_pnp_vendor_options_and_anonymous() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let adapter = pick_ipv4_adapter();
            let mut adapter_w = to_wide_z(&adapter.name);
            let pnp = DhcpPnpChange {
                version: 0,
                host_name_changed: FALSE,
                mask_changed: FALSE,
                gateway_changed: FALSE,
                class_id_changed: TRUE,
            };

            // Standard (non-admin) guest token: privileged mutations fail with ERROR_ACCESS_DENIED.
            assert!(!is_guest_dhcp_admin());
            let mut ev: HANDLE = null_mut();
            let mut name_ptr: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    &mut ev,
                    &mut name_ptr,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp, null_mut()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                WaitForSingleObject(ev, 0),
                WAIT_TIMEOUT,
                "unauthorized PnP event must not signal listeners"
            );

            let empty_arr = DhcpCapiParamsArray {
                n_params: 0,
                params: null_mut(),
            };
            let mut rem0: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem0,
                ),
                ERROR_SUCCESS
            );

            let mut payload = [0x42u8; 16];
            let mut ok_param = DhcpCapiParams {
                flags: 0,
                option_id: 10,
                is_vendor: TRUE,
                data: payload.as_mut_ptr(),
                n_bytes_data: payload.len() as DWORD,
            };
            let ok_arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut ok_param,
            };
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &ok_arr,
                    null_mut(),
                ),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_DELETE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &ok_arr,
                    null_mut(),
                ),
                ERROR_ACCESS_DENIED
            );
            let mut rem1: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem1,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rem1, rem0);

            // Anonymous impersonation token: all 7 exports return ERROR_ACCESS_DENIED.
            {
                assert_eq!(ImpersonateAnonymousToken(GetCurrentThread()), TRUE);
                let _revert = RevertOnDrop;

                let mut anon_ev: HANDLE = null_mut();
                let mut anon_name: LPWSTR = null_mut();
                assert_eq!(
                    DhcpRegisterConnectionStateNotification(
                        u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                        &mut anon_ev,
                        &mut anon_name,
                    ),
                    ERROR_ACCESS_DENIED
                );
                let mut st = DhcpNotificationStatusArray {
                    elements: null_mut(),
                    num_elements: 0,
                    _pad: 0,
                };
                assert_eq!(
                    DhcpGetNotificationStatus(name_ptr, &mut st),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(
                    DhcpDeRegisterConnectionStateNotification(
                        u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                        name_ptr,
                    ),
                    ERROR_ACCESS_DENIED
                );
                let mut sz: DWORD = 0;
                assert_eq!(
                    DhcpEnumClasses(0, adapter_w.as_mut_ptr(), &mut sz, null_mut()),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(
                    DhcpHandlePnPEvent(
                        0,
                        DHCP_CALLER_TCPUI,
                        adapter_w.as_mut_ptr(),
                        &pnp,
                        null_mut()
                    ),
                    ERROR_ACCESS_DENIED
                );
                let mut anon_rem: DWORD = 0;
                assert_eq!(
                    DhcpSetMSFTVendorSpecificOptions(
                        MSFT_VENDOR_FLAG_QUERY_SIZE,
                        adapter_w.as_mut_ptr(),
                        null_mut(),
                        &empty_arr,
                        &mut anon_rem,
                    ),
                    ERROR_ACCESS_DENIED
                );
                let mut names: *mut LPWSTR = null_mut();
                let mut count: DWORD = 0;
                assert_eq!(
                    DhcpGetDhcpServicedConnctions(0, &mut names, &mut count),
                    ERROR_ACCESS_DENIED
                );
            }

            // Cleanup registration under restored authenticated token.
            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED),
                    name_ptr,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CloseHandle(ev), TRUE);
            crate::heap::free(name_ptr.cast());
        }
    }

    #[test]
    fn pnp_event_class_fixup_enable_transitions_and_enum_classes_round_trip() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _admin = test_admin_token();
            let adapter = pick_ipv4_adapter();
            let mut adapter_w = to_wide_z(&adapter.name);

            // Negative checks for DhcpHandlePnPEvent.
            let pnp_ok = DhcpPnpChange {
                version: 0,
                host_name_changed: FALSE,
                mask_changed: FALSE,
                gateway_changed: FALSE,
                class_id_changed: TRUE,
            };
            let pnp_bad_ver = DhcpPnpChange {
                version: 1,
                ..pnp_ok
            };
            assert_eq!(
                DhcpHandlePnPEvent(1, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp_ok, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpHandlePnPEvent(0, 2, adapter_w.as_mut_ptr(), &pnp_ok, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpHandlePnPEvent(
                    0,
                    DHCP_CALLER_TCPUI,
                    adapter_w.as_mut_ptr(),
                    &pnp_ok,
                    0x1usize as LPVOID
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp_bad_ver, null_mut()),
                ERROR_NOT_SUPPORTED
            );
            let mut missing_w = to_wide_z("nonexistent_notify115_if99");
            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, missing_w.as_mut_ptr(), &pnp_ok, null_mut()),
                ERROR_FILE_NOT_FOUND
            );

            // Negative checks for DhcpEnumClasses.
            let mut sz: DWORD = 16;
            assert_eq!(
                DhcpEnumClasses(0, adapter_w.as_mut_ptr(), &mut sz, null_mut()),
                ERROR_INVALID_DATA
            );
            assert_eq!(
                DhcpEnumClasses(1, adapter_w.as_mut_ptr(), &mut sz, null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Populate guest registry DhcpClassId and verify FixupDhcpClassId + DhcpEnumClasses.
            let subkey = format!("{TCPIP_INTERFACES_ROOT}\\{}", adapter.name);
            let subkey_w = to_wide_z(&subkey);
            let mut hk: HANDLE = null_mut();
            let mut disp: DWORD = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_VALUE,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let cls_val_w = to_wide_z(REG_VAL_DHCP_CLASS_ID);
            let cls_str_w = to_wide_z("UnitClass115");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    cls_val_w.as_ptr(),
                    0,
                    REG_SZ,
                    cls_str_w.as_ptr().cast::<u8>(),
                    (cls_str_w.len() * 2) as DWORD,
                ),
                ERROR_SUCCESS
            );

            // Register param-change + connection-state events to verify DhcpHandlePnPEvent signals both.
            let mut param = DhcpCapiParams {
                flags: 0,
                option_id: OPTION_MTU,
                is_vendor: FALSE,
                data: null_mut(),
                n_bytes_data: 0,
            };
            let arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut param,
            };
            let mut pc_ev: HANDLE = null_mut();
            assert_eq!(
                DhcpRegisterParamChange(
                    DHCPCAPI_REGISTER_HANDLE_EVENT,
                    null_mut(),
                    adapter_w.as_ptr(),
                    null_mut(),
                    &arr,
                    &mut pc_ev,
                ),
                ERROR_SUCCESS
            );

            let mut cs_ev: HANDLE = null_mut();
            let mut cs_name: LPWSTR = null_mut();
            assert_eq!(
                DhcpRegisterConnectionStateNotification(
                    u32::from(
                        DHCP_NOTIFICATION_TYPE_DHCP_ENABLED
                            | DHCP_NOTIFICATION_TYPE_DHCP_DISABLED
                            | DHCP_NOTIFICATION_TYPE_LEASE_CHANGED
                    ),
                    &mut cs_ev,
                    &mut cs_name,
                ),
                ERROR_SUCCESS
            );

            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp_ok, null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(WaitForSingleObject(pc_ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(cs_ev, 0), WAIT_OBJECT_0);
            assert_eq!(DhcpDeRegisterParamChange(0, null_mut(), pc_ev), ERROR_SUCCESS);

            // Drain initial LEASE_CHANGED.
            let mut init_st = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(DhcpGetNotificationStatus(cs_name, &mut init_st), ERROR_SUCCESS);
            for idx in 0..(init_st.num_elements as usize) {
                let e = read_unaligned(init_st.elements.add(idx));
                for j in 0..(e.num_adapters as usize) {
                    crate::heap::free(read_unaligned(e.adapter_names.add(j)).cast());
                }
                if !e.adapter_names.is_null() {
                    crate::heap::free(e.adapter_names.cast());
                }
            }
            crate::heap::free(init_st.elements.cast());

            // Toggle EnableDHCP = 0 -> DhcpHandlePnPEvent emits DHCP_DISABLED; toggle back -> DHCP_ENABLED.
            let en_val_w = to_wide_z(REG_VAL_ENABLE_DHCP);
            let zero_dw: DWORD = 0;
            assert_eq!(
                RegSetValueExW(
                    hk,
                    en_val_w.as_ptr(),
                    0,
                    REG_DWORD,
                    (&zero_dw as *const DWORD).cast::<u8>(),
                    size_of::<DWORD>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp_ok, null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(WaitForSingleObject(cs_ev, 0), WAIT_OBJECT_0);
            let mut dis_st = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(DhcpGetNotificationStatus(cs_name, &mut dis_st), ERROR_SUCCESS);
            let mut saw_disabled = false;
            for idx in 0..(dis_st.num_elements as usize) {
                let e = read_unaligned(dis_st.elements.add(idx));
                if e.event_type == DHCP_NOTIFICATION_TYPE_DHCP_DISABLED && e.num_adapters == 1 {
                    saw_disabled = true;
                }
                for j in 0..(e.num_adapters as usize) {
                    crate::heap::free(read_unaligned(e.adapter_names.add(j)).cast());
                }
                if !e.adapter_names.is_null() {
                    crate::heap::free(e.adapter_names.cast());
                }
            }
            crate::heap::free(dis_st.elements.cast());
            assert!(saw_disabled, "expected DHCP_DISABLED transition notification");

            let one_dw: DWORD = 1;
            assert_eq!(
                RegSetValueExW(
                    hk,
                    en_val_w.as_ptr(),
                    0,
                    REG_DWORD,
                    (&one_dw as *const DWORD).cast::<u8>(),
                    size_of::<DWORD>() as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp_ok, null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(WaitForSingleObject(cs_ev, 0), WAIT_OBJECT_0);
            let mut en_st = DhcpNotificationStatusArray {
                elements: null_mut(),
                num_elements: 0,
                _pad: 0,
            };
            assert_eq!(DhcpGetNotificationStatus(cs_name, &mut en_st), ERROR_SUCCESS);
            let mut saw_enabled = false;
            for idx in 0..(en_st.num_elements as usize) {
                let e = read_unaligned(en_st.elements.add(idx));
                if e.event_type == DHCP_NOTIFICATION_TYPE_DHCP_ENABLED && e.num_adapters == 1 {
                    saw_enabled = true;
                }
                for j in 0..(e.num_adapters as usize) {
                    crate::heap::free(read_unaligned(e.adapter_names.add(j)).cast());
                }
                if !e.adapter_names.is_null() {
                    crate::heap::free(e.adapter_names.cast());
                }
            }
            crate::heap::free(en_st.elements.cast());
            assert!(saw_enabled, "expected DHCP_ENABLED transition notification");

            assert_eq!(
                DhcpDeRegisterConnectionStateNotification(
                    u32::from(
                        DHCP_NOTIFICATION_TYPE_DHCP_ENABLED
                            | DHCP_NOTIFICATION_TYPE_DHCP_DISABLED
                            | DHCP_NOTIFICATION_TYPE_LEASE_CHANGED
                    ),
                    cs_name,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CloseHandle(cs_ev), TRUE);
            crate::heap::free(cs_name.cast());

            // Confirm FixupDhcpClassId wrote DhcpClassIdBin.
            let (ty, bin) = query_reg_value_raw(hk, REG_VAL_DHCP_CLASS_ID_BIN)
                .unwrap()
                .expect("expected DhcpClassIdBin");
            assert_eq!(ty, REG_BINARY);
            assert_eq!(bin, b"UnitClass115");

            // Size probe -> ERROR_MORE_DATA with exact required bytes.
            sz = 0;
            assert_eq!(
                DhcpEnumClasses(0, adapter_w.as_mut_ptr(), &mut sz, null_mut()),
                ERROR_MORE_DATA
            );
            assert!(sz >= (size_of::<DhcpClassInfo>() + 12 + 26 + 2) as DWORD);

            // Unaligned buffer fill -> ERROR_SUCCESS, *size == 1.
            let mut slab = vec![0x5Au8; (sz as usize) + 2];
            let unaligned_buf = slab.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(
                DhcpEnumClasses(0, adapter_w.as_mut_ptr(), &mut sz, unaligned_buf),
                ERROR_SUCCESS
            );
            assert_eq!(sz, 1);
            assert_eq!(slab[0], 0x5A);
            assert_eq!(slab[slab.len() - 1], 0x5A);

            let info = read_unaligned(unaligned_buf.cast::<DhcpClassInfo>());
            assert_eq!(info.flags, 0);
            assert_eq!(
                read_wide_checked(info.class_name as LPCWSTR).unwrap(),
                "UnitClass115"
            );
            assert!(info.class_descr.is_null());
            assert_eq!(info.class_data_len, 12);
            let got_data = std::slice::from_raw_parts(info.class_data, info.class_data_len as usize);
            assert_eq!(got_data, b"UnitClass115");

            assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr());

            // Without registry class, DhcpEnumClasses returns 0 classes cleanly.
            sz = 0;
            assert_eq!(
                DhcpEnumClasses(0, adapter_w.as_mut_ptr(), &mut sz, null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(sz, 0);
        }
    }

    #[test]
    fn msft_vendor_options_per_adapter_backing_class_consumption_and_budget() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _admin = test_admin_token();
            let adapter = pick_ipv4_adapter();
            let mut adapter_w = to_wide_z(&adapter.name);
            let mut guid_w = to_wide_z(&adapter.guid_str);

            let empty_arr = DhcpCapiParamsArray {
                n_params: 0,
                params: null_mut(),
            };
            let mut rem0: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem0,
                ),
                ERROR_SUCCESS
            );
            assert!(rem0 > 0 && rem0 < DHCP_MAX_MESSAGE_SIZE as DWORD);

            // Option 0xdc (220) is rejected with ERROR_NOT_SUPPORTED; option 0 / 255 -> ERROR_INVALID_PARAMETER.
            let mut bad_payload = [1u8, 2, 3, 4];
            let mut bad_param = DhcpCapiParams {
                flags: 0,
                option_id: MSFT_VENDOR_FORBIDDEN_OPT,
                is_vendor: TRUE,
                data: bad_payload.as_mut_ptr(),
                n_bytes_data: bad_payload.len() as DWORD,
            };
            let bad_arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut bad_param,
            };
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &bad_arr,
                    null_mut(),
                ),
                ERROR_NOT_SUPPORTED
            );
            (*bad_arr.params).option_id = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &bad_arr,
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            (*bad_arr.params).option_id = 255;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &bad_arr,
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );

            // Add a valid vendor option by OS name, confirm visible via canonical {GUID} alias,
            // and verify 4096-byte DHCP message budget is enforced atomically.
            let mut payload = [0x42u8; 16];
            let mut ok_param = DhcpCapiParams {
                flags: 0,
                option_id: 10,
                is_vendor: TRUE,
                data: payload.as_mut_ptr(),
                n_bytes_data: payload.len() as DWORD,
            };
            let ok_arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut ok_param,
            };
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &ok_arr,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let mut rem_name: DWORD = 0;
            let mut rem_guid: DWORD = 0;
            let mut request = DhcpCapiParams { data: null_mut(), n_bytes_data: 0, ..ok_param };
            let recv = DhcpCapiParamsArray { n_params: 1, params: &mut request };
            let mut result = [0u8; 16];
            let mut size = result.len() as u32;
            assert_eq!(super::super::DhcpRequestParams(
                0, null_mut(), guid_w.as_ptr(), null_mut(), null_mut(), &recv,
                result.as_mut_ptr(), &mut size, null_mut(),
            ), ERROR_SUCCESS);
            assert_eq!(result, payload);
            assert_eq!(request.data, result.as_mut_ptr());
            assert_eq!(request.n_bytes_data, size);
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem_name,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    guid_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem_guid,
                ),
                ERROR_SUCCESS
            );
            assert!(rem_name < rem0);
            assert_eq!(
                rem_name, rem_guid,
                "OS name and canonical GUID must share the same per-adapter backing"
            );

            // Oversized SET exceeding 0x1000 bytes fails with ERROR_MORE_DATA without mutating state.
            let mut huge_payload = vec![0x99u8; 3900];
            let mut huge_param = DhcpCapiParams {
                flags: 0,
                option_id: 14,
                is_vendor: TRUE,
                data: huge_payload.as_mut_ptr(),
                n_bytes_data: huge_payload.len() as DWORD,
            };
            let huge_arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut huge_param,
            };
            let mut rem_on_err: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &huge_arr,
                    &mut rem_on_err,
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(rem_on_err, rem_name);

            // Real class/vendor-option consumption: configure DhcpClassId + class-scoped vendor option.
            let subkey = format!("{TCPIP_INTERFACES_ROOT}\\{}", adapter.name);
            let subkey_w = to_wide_z(&subkey);
            let mut hk: HANDLE = null_mut();
            let mut disp: DWORD = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE_VALUE,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let cls_val_w = to_wide_z(REG_VAL_DHCP_CLASS_ID);
            let cls_str_w = to_wide_z("CorpClass115");
            assert_eq!(
                RegSetValueExW(
                    hk,
                    cls_val_w.as_ptr(),
                    0,
                    REG_SZ,
                    cls_str_w.as_ptr().cast::<u8>(),
                    (cls_str_w.len() * 2) as DWORD,
                ),
                ERROR_SUCCESS
            );
            let pnp_cls = DhcpPnpChange {
                version: 0,
                host_name_changed: FALSE,
                mask_changed: FALSE,
                gateway_changed: FALSE,
                class_id_changed: TRUE,
            };
            assert_eq!(
                DhcpHandlePnPEvent(0, DHCP_CALLER_TCPUI, adapter_w.as_mut_ptr(), &pnp_cls, null_mut()),
                ERROR_SUCCESS
            );

            // QUERY_SIZE with ClassId == NULL consumes active Option 77 ("CorpClass115": 2 + 12 = 14B).
            let mut rem_with_cls: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem_with_cls,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rem_with_cls + 14, rem_name);

            // Set class-scoped vendor option for "CorpClass115" and an unrelated class "OtherClass".
            let mut corp_bytes = *b"CorpClass115";
            let corp_cid = DhcpCapiClassId {
                flags: 0,
                data: corp_bytes.as_mut_ptr(),
                n_bytes_data: corp_bytes.len() as DWORD,
            };
            let mut corp_opt_data = [0x7Au8; 20];
            let mut corp_param = DhcpCapiParams {
                flags: 0,
                option_id: 11,
                is_vendor: TRUE,
                data: corp_opt_data.as_mut_ptr(),
                n_bytes_data: corp_opt_data.len() as DWORD,
            };
            let corp_arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut corp_param,
            };
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    &corp_cid,
                    &corp_arr,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );

            let mut other_bytes = *b"OtherClass";
            let other_cid = DhcpCapiClassId {
                flags: 0,
                data: other_bytes.as_mut_ptr(),
                n_bytes_data: other_bytes.len() as DWORD,
            };
            let mut other_param = DhcpCapiParams {
                flags: 0,
                option_id: 12,
                is_vendor: TRUE,
                data: corp_opt_data.as_mut_ptr(),
                n_bytes_data: corp_opt_data.len() as DWORD,
            };
            let other_arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut other_param,
            };
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_SET,
                    adapter_w.as_mut_ptr(),
                    &other_cid,
                    &other_arr,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );

            // Consumer resolves active class + both default opt 10 and "CorpClass115" opt 11,
            // excluding "OtherClass" opt 12.
            let (eff_cls, eff_opts) =
                collect_effective_adapter_options(&adapter.name, &adapter, None);
            assert_eq!(eff_cls, b"CorpClass115");
            assert!(eff_opts.iter().any(|(id, v, d)| *id == 10 && *v && d == &payload));
            assert!(eff_opts
                .iter()
                .any(|(id, v, d)| *id == 11 && *v && d == &corp_opt_data));
            assert!(!eff_opts.iter().any(|(id, _, _)| *id == 12));

            let mut rem_with_cls_opt: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem_with_cls_opt,
                ),
                ERROR_SUCCESS
            );
            assert!(rem_with_cls_opt < rem_with_cls);

            // Per-adapter isolation: if a second IPv4 adapter exists, its options are unaffected.
            if let Some(other_adapter) = enumerate_host_adapters()
                .into_iter()
                .find(|a| a.ipv4_addr.is_some() && !a.guid_str.eq_ignore_ascii_case(&adapter.guid_str))
            {
                let (_, other_opts) =
                    collect_effective_adapter_options(&other_adapter.name, &other_adapter, None);
                assert!(
                    !other_opts.iter().any(|(id, _, _)| *id == 10 || *id == 11),
                    "vendor options must be strictly isolated per adapter"
                );
            }

            // Clean up vendor options & guest registry class -> remaining size restores to rem0.
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_DELETE,
                    adapter_w.as_mut_ptr(),
                    &corp_cid,
                    &corp_arr,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_DELETE,
                    adapter_w.as_mut_ptr(),
                    &other_cid,
                    &other_arr,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_DELETE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &ok_arr,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr());

            let mut rem2: DWORD = 0;
            assert_eq!(
                DhcpSetMSFTVendorSpecificOptions(
                    MSFT_VENDOR_FLAG_QUERY_SIZE,
                    adapter_w.as_mut_ptr(),
                    null_mut(),
                    &empty_arr,
                    &mut rem2,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rem2, rem0);

            // DhcpGetDhcpServicedConnctions validation, overlap rejection & positive enumeration.
            let mut names: *mut LPWSTR = null_mut();
            let mut count: DWORD = 0;
            assert_eq!(
                DhcpGetDhcpServicedConnctions(1, &mut names, &mut count),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpGetDhcpServicedConnctions(0, null_mut(), &mut count),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpGetDhcpServicedConnctions(0, &mut names, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut ov_slab = [0u8; 16];
            assert_eq!(
                DhcpGetDhcpServicedConnctions(
                    0,
                    ov_slab.as_mut_ptr().cast::<*mut LPWSTR>(),
                    ov_slab.as_mut_ptr().add(4).cast::<DWORD>(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DhcpGetDhcpServicedConnctions(0, &mut names, &mut count),
                ERROR_SUCCESS
            );
            assert!(!names.is_null());
            for i in 0..(count as usize) {
                let s_ptr = read_unaligned(names.add(i));
                assert!(!s_ptr.is_null());
                let s = read_wide_checked(s_ptr as LPCWSTR).unwrap();
                assert!(find_adapter(&s).is_some());
                crate::heap::free(s_ptr.cast());
            }
            crate::heap::free(names.cast());
        }
    }
}
