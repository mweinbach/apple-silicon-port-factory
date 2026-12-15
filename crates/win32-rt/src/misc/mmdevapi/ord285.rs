//! Verified retail Windows x64 `mmdevapi.dll` ordinal `#6` guest-local endpoint
//! producer implementation (`Ord6_CreateDeviceProducer`, RVA `0x40ee0`).
//!
//! # Factual ABI and behavior evidence
//! Statically verified (read-only `llvm-objdump -d` / PE export, `.pdata`, and
//! `.rdata` inspection, zero code copied or executed) against Microsoft Windows
//! 10 x64 `MMDevAPI.DLL` 10.0.10240.16384 (SHA-256
//! `00a8b3f7451f01b9368c7f105983a278dbf1850676799bd6db8b991e3f74596e`,
//! ImageBase `0x180000000`):
//!
//! - **Implemented (1 export)**:
//!   - `#6` (`Ord6_CreateDeviceProducer`, RVA `0x40ee0`):
//!     `HRESULT WINAPI (void **ppProducer)`.
//!     Tail-calls internal COM activation helper `0x1800177c0` with
//!     `L"MMDEVAPI.DLL"`, `CLSID {06cca63e-9941-441b-b004-39f999ada412}`
//!     (`0x1800580e0`, ATL object map entry `0x180066720`, factory `0x18001d0e0`),
//!     and `IID {8079001f-4cbb-4eb9-85df-a7e5eb250e7d}` (`0x1800580f0`, COM map
//!     `0x1800570d0`, constructor `0x18001d3dc`, vtable `0x1800529e8`).
//!     The 14-slot COM vtable (`0x1800529e8` slots `0..=13`) implements the
//!     guest-local MMDevice endpoint producer:
//!     - `slot[0..=2]`: `QueryInterface` (`IUnknown` and `{8079001f-...}`),
//!       `AddRef`, `Release` (tracks module lock count for `#16` `DllCanUnloadNow`).
//!     - `slot[3]` (`0x41900`): `CreateEndpoint(EDataFlow flow, BOOL bInitiallyEnabled, IMMDevice **ppDevice)`
//!       Creates a fresh GUID via `CoCreateGuid`, creates
//!       `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{Render|Capture}\{guid}\Properties`,
//!       sets `DeviceState` (`0x40000004` if enabled else `0x50000004` — staged +
//!       `DEVICE_STATE_NOTPRESENT`), writes UTC `SYSTEMTIME` (16-byte `VT_BLOB`)
//!       to `PKEY {b3f8fa53-0004-438e-9003-51a46e139bfc}, 15`, and returns a
//!       private 2-interface `IMMDevice` + `IMMEndpoint` backed by that HKLM subtree.
//!     - `slot[4]` (`0x42310`): `RemoveEndpoint(IMMDevice *pDevice)`
//!       Deletes the live owned endpoint's HKLM subtree via `RegDeleteTreeW`
//!       using its private key path, marks it removed, and broadcasts
//!       `DeviceStateChanged` (if needed) + `DeviceRemoved` (`type=3`, mask
//!       `0x400`, `0x44248`) via `#12`.
//!     - `slot[5]` (`0x425f0`): `SetDefaultEndpoint(IMMDevice *pDevice, ERole role)`
//!       Validates `role < 3`, checks optional role/flow mask
//!       `PKEY {f3e80bef-1723-4ff2-bcc4-7f83dc5e46d4}, 3` (`VT_UI4`,
//!       `0x18dec`/`0x3718f`), requires effective `GetState() == 1`, writes UTC
//!       `SYSTEMTIME` `REG_BINARY` to `Role:<role>` (coupling `eConsole(0)` <->
//!       `eMultimedia(1)` with rollback), and broadcasts `DefaultDeviceChanged`
//!       (`type=4`, mask `0x400`, `0x44038`) via `#12`.
//!     - `slot[6]` (`0x1d460`): `SetEndpointState(IMMDevice *pDevice, DWORD dwState)`
//!       Validates `dwState in {1, 2, 4, 8}` (`bt 0x116`), updates low nibble of
//!       `DeviceState` via `0x1d4b8`, records `QueryUnbiasedInterruptTime`
//!       (`VT_UI8`) to `PKEY {194ef948-7cdb-403e-9f47-19418f7b24fd}, 1` when
//!       effective state becomes `1`, and broadcasts `DeviceStateChanged`
//!       (`type=1`, mask `0x400`, `0x44328`) via `#12`.
//!     - `slot[7]` (`0x41db0`): `SetEndpointEnabled(IMMDevice *pDevice, BOOL bEnable)`
//!       Clears (`bEnable != 0`) or sets (`bEnable == 0`) raw bit `0x10000000`
//!       (which maps non-`NOTPRESENT` effective state to `DEVICE_STATE_DISABLED`
//!       `2` in `0x1c22c`).
//!     - `slot[8]` (`0x42210`): `SetEndpointHidden(IMMDevice *pDevice, BOOL bHidden)`
//!       Sets (`bHidden != 0`) or clears (`bHidden == 0`) raw bit `0x20000000`
//!       (which maps effective state to `DEVICE_STATE_NOTPRESENT` `4`).
//!     - `slot[9]` (`0x42150` -> `0x4762c`):
//!       `ComputeEndpointRank(HKEY hKeyBase, DWORD eRole, DWORD eFlow, const void *pFactors, DWORD *pdwRank)`
//!       Evaluates `DefaultDeviceHeuristics` (`OEM` -> `Default` fallback)
//!       `Exceptions` (`0x46db4`/`0x464e4`/`0x473ec`) and 7 weighted factors
//!       `Factor_0..Factor_6` (`0x468e0`/`0x471c4`, stride `0x14`) into a
//!       `base + min(sum, 0x3fffffff)` rank score.
//!     - `slot[10]` (`0x279e0`): `GetReservedZero(DWORD *pOut)`
//!       Writes `0` to `*pOut` and returns `S_OK`.
//!     - `slot[11]` (`0x41e40`): `PublishEndpoint(IMMDevice *pDevice)`
//!       Clears staging bit `0x40000000` (`0x42184`) and broadcasts `DeviceAdded`
//!       (`type=2`, mask `0x400`, `0x44168`) via `#12`.
//!     - `slot[12]` (`0x424a0`):
//!       `NotifyDefaultEndpointChanged(IMMDevice *pDevice, ERole role, DWORD flags)`
//!       Validates live owned endpoint + `role < 3` and broadcasts
//!       `DefaultDeviceChanged` (`type=4`, mask `0x400`) via `#12`.
//!     - `slot[13]` (`0x42290`):
//!       `NotifyDefaultEndpointChangedById(EDataFlow flow, ERole role, LPCWSTR id, DWORD flags)`
//!       Validates `flow < 2`, `role < 3`, and bounded `id`, then broadcasts
//!       `DefaultDeviceChanged` (`type=4`, mask `0x400`) via `#12` with
//!       `eConsole(0)` <-> `eMultimedia(1)` coupling.
//!
//! - **Withheld (5 exports — remain Wine 12 stubs)**:
//!   - `#2` (`0x15e0`): internal DLL-cache & notification-manager teardown (no
//!     guest-observable cache; private `audio53` bus).
//!   - `#3` (`0x1cbf0`): inert internal DLL-cache array initializer.
//!   - `#13` (`0x4de30`): `IsDebuggerPresent`-gated varargs `OutputDebugStringA`
//!     logger (`IsDebuggerPresent` is always `FALSE`, returns `void`).
//!   - `#14` (`0x1cbc0`): `AUDIOSES.DLL` `CPolicyConfigClient`
//!     `{870af99c-171d-4f9e-af0d-e63df40c2bc9}` /
//!     `{ca286fc3-91fd-42c3-8e9b-caafa66242e3}` (no `audioses.dll` image/PDB or
//!     runtime implementation; host audio policy out of scope).
//!   - `#15` (`0x1b6f0`): inert internal device-cache purge.
//!
//! # Hardening, scope, and limits
//! - Producer (`PrivateComTable<ProducerState, 1>`) and 2-interface device
//!   (`PrivateComTable<ProducedDeviceState, 2>`) publish only vtable pointer
//!   headers to guest memory; all state, ownership, and registry subkeys remain
//!   in private Rust memory.
//! - All endpoint mutations and device-based notifications require exact live,
//!   untampered `IMMDevice` identity owned by the live calling producer;
//!   external/forged COM objects, copied/tampered headers, secondary
//!   `IMMEndpoint` pointers, cross-producer devices, stale producers, and
//!   guest-supplied registry paths are rejected without executing external COM
//!   callbacks or mutating the virtual registry.
//! - Strictly guest-local: persists state only in the process-local `advapi32`
//!   virtual HKLM registry and dispatches notifications purely in-process via
//!   `audio53::Ord12_SendNotification`. Zero host audio hardware, host OS
//!   registry, or host policy changes.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

#![allow(non_snake_case)]

use super::audio53::{Ord12_SendNotification, Ord4_CreateRegistryPropertyStore};
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use crate::audio::com::{GUID, IID_IMMDevice, IID_IMMEndpoint, IID_IUnknown};
use crate::audio::propsys::{PROPERTYKEY, VT_BLOB, VT_UI4};
use crate::com::private::PrivateComTable;
use crate::com::register_vtable_once;
use crate::kernel32::guest::{
    read as guest_read, wide as guest_wide, writable as guest_writable, write as guest_write,
};
use crate::kernel32::time::{GetSystemTime, QueryUnbiasedInterruptTime};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::ole32::{
    CLSIDFromString, CoCreateGuid, CoTaskMemAlloc, CoTaskMemFree, StringFromGUID2,
};
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT,
    LPCWSTR, SYSTEMTIME, S_OK,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut, write_unaligned};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// Retail IID at 0x1800580f0 (CLSID 0x1800580e0 = {06cca63e-9941-441b-b004-39f999ada412}).
const IID_IMMDEVICE_PRODUCER: GUID = GUID::new(
    0x8079_001F,
    0x4CBB,
    0x4EB9,
    [0x85, 0xDF, 0xA7, 0xE5, 0xEB, 0x25, 0x0E, 0x7D],
);

// Retail PKEYs verified in MMDevAPI.DLL 10.0.10240.16384.
// 0x180058308: endpoint creation UTC SYSTEMTIME (16-byte VT_BLOB).
const PKEY_ENDPOINT_CREATED_TIME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::new(
        0xB3F8_FA53,
        0x0004,
        0x438E,
        [0x90, 0x03, 0x51, 0xA4, 0x6E, 0x13, 0x9B, 0xFC],
    ),
    pid: 15,
};
// 0x1800582f0: last-active unbiased interrupt time (VT_UI8).
const PKEY_ENDPOINT_ACTIVE_TIME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::new(
        0x194E_F948,
        0x7CDB,
        0x403E,
        [0x9F, 0x47, 0x19, 0x41, 0x8F, 0x7B, 0x24, 0xFD],
    ),
    pid: 1,
};
// 0x180053810: optional default-role / data-flow policy bitmask (VT_UI4).
const PKEY_ENDPOINT_ROLE_POLICY: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::new(
        0xF3E8_0BEF,
        0x1723,
        0x4FF2,
        [0xBC, 0xC4, 0x7F, 0x83, 0xDC, 0x5E, 0x46, 0xD4],
    ),
    pid: 3,
};

const GUID_NULL: GUID = GUID::new(0, 0, 0, [0; 8]);

// Registry constants (winreg.h / winnt.h).
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_READ_WRITE: u32 = 0x0002_001F;
const KEY_WOW64_64KEY: u32 = 0x0100;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const RRF_RT_REG_BINARY: u32 = 0x0000_0008;

// STGM access modes for IMMDevice::OpenPropertyStore.
const STGM_READ: u32 = 0;
const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;

// MMDevice states & internal raw-state override bits (verified at 0x18001c22c).
const DEVICE_STATE_ACTIVE: u32 = 1;
const DEVICE_STATE_DISABLED: u32 = 2;
const DEVICE_STATE_NOTPRESENT: u32 = 4;
const STATE_MASK_LOW: u32 = 0x0000_000F;
const STATE_FLAG_DISABLED_OVERRIDE: u32 = 0x1000_0000;
const STATE_FLAG_HIDDEN: u32 = 0x2000_0000;
const STATE_FLAG_STAGING: u32 = 0x4000_0000;

// Notification bus mask and packet event types (0x43500, 0x44038..0x44328).
const NOTIFY_MASK_ENDPOINT: u32 = 0x0000_0400;
const NOTIFY_TYPE_STATE_CHANGED: u32 = 1;
const NOTIFY_TYPE_DEVICE_ADDED: u32 = 2;
const NOTIFY_TYPE_DEVICE_REMOVED: u32 = 3;
const NOTIFY_TYPE_DEFAULT_CHANGED: u32 = 4;

// PROPVARIANT VARTYPE not re-exported by audio::propsys.
const VT_UI8: u16 = 21;

// Bounds.
const MAX_LIVE_PRODUCERS: usize = 256;
const MAX_LIVE_DEVICES: usize = 1024;
const MAX_ENDPOINT_ID_CHARS: usize = 512;
const MAX_ROLE_VALUE_BYTES: usize = 256;
const MAX_EXCEPTIONS: u32 = 256;
const MAX_EXCEPTION_GUIDS: u32 = 256;

const MMDEVICES_BASE: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices";
const HEURISTICS_HKLM_BASE: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\DefaultDeviceHeuristics";
const HEURISTICS_REL_BASE: &str = "DefaultDeviceHeuristics";

// Retail factor name tables (0x180058a60, 0x180058ae0, 0x180058b00, 0x180058b30).
const FORM_FACTORS: [&str; 11] = [
    "RemoteNetworkDevice",
    "Speakers",
    "LineLevel",
    "Headphones",
    "Microphone",
    "Headset",
    "Handset",
    "UnknownDigitalPassthrough",
    "SPDIF",
    "DigitalAudioDisplayDevice",
    "UnknownFormFactor",
];
const BUS_TYPES: [&str; 6] = [
    "HDAUDIO",
    "BTHENUM",
    "BTHHFENUM",
    "USB",
    "PCI",
    "UnknownBusType",
];
const GEN_LOCATIONS: [&str; 4] = [
    "GenLocPrimaryBox",
    "GenLocInternal",
    "GenLocSeparate",
    "GenLocOther",
];
const GEO_LOCATIONS: [Option<&str>; 16] = [
    None,
    Some("GeoLocRear"),
    Some("GeoLocFront"),
    Some("GeoLocLeft"),
    Some("GeoLocRight"),
    Some("GeoLocTop"),
    Some("GeoLocBottom"),
    Some("GeoLocRearPanel"),
    Some("GeoLocRiser"),
    Some("GeoLocInsideMobileLid"),
    Some("GeoLocDrivebay"),
    Some("GeoLocHDMI"),
    Some("GeoLocOutsideMobileLid"),
    Some("GeoLocATAPI"),
    Some("GeoLocReserved5"),
    Some("GeoLocReserved6"),
];

const EXCEPTION_FACTOR_NAMES: [&str; 5] = [
    "FormFactor",
    "BusType",
    "JackDetection",
    "GenLocation",
    "GeoLocation",
];

// ---------------------------------------------------------------------------
// Private COM state tables & vtable registration
// ---------------------------------------------------------------------------

static NEXT_PRODUCER_ID: AtomicU64 = AtomicU64::new(1);

struct ProducerState {
    id: u64,
}

impl ProducerState {
    fn new() -> Arc<Self> {
        super::SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
        let id = NEXT_PRODUCER_ID.fetch_add(1, Ordering::Relaxed);
        Arc::new(Self { id })
    }
}

impl Drop for ProducerState {
    fn drop(&mut self) {
        let _ = super::SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
}

struct DeviceLifecycle {
    removed: bool,
}

struct ProducedDeviceState {
    owner_producer_id: u64,
    flow: u32,
    id_units: Vec<u16>,
    reg_subkey_w: Vec<u16>,
    props_subkey_w: Vec<u16>,
    lifecycle: Mutex<DeviceLifecycle>,
}

impl ProducedDeviceState {
    fn new(
        owner_producer_id: u64,
        flow: u32,
        id_units: Vec<u16>,
        reg_subkey_w: Vec<u16>,
        props_subkey_w: Vec<u16>,
    ) -> Arc<Self> {
        super::SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
        Arc::new(Self {
            owner_producer_id,
            flow,
            id_units,
            reg_subkey_w,
            props_subkey_w,
            lifecycle: Mutex::new(DeviceLifecycle { removed: false }),
        })
    }

    fn is_removed(&self) -> bool {
        self.lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .removed
    }
}

impl Drop for ProducedDeviceState {
    fn drop(&mut self) {
        let _ = super::SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
}

static PRODUCERS: LazyLock<PrivateComTable<ProducerState, 1>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_PRODUCERS));

static PRODUCED_DEVICES: LazyLock<PrivateComTable<ProducedDeviceState, 2>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_DEVICES));

static PRODUCER_VTBL: OnceLock<[usize; 14]> = OnceLock::new();
static PRODUCED_DEVICE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static PRODUCED_ENDPOINT_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn producer_vtable() -> *const usize {
    register_vtable_once(&PRODUCER_VTBL, || {
        [
            producer_qi as *const () as usize,
            producer_add_ref as *const () as usize,
            producer_release as *const () as usize,
            producer_create_endpoint as *const () as usize,
            producer_remove_endpoint as *const () as usize,
            producer_set_default_endpoint as *const () as usize,
            producer_set_endpoint_state as *const () as usize,
            producer_set_endpoint_enabled as *const () as usize,
            producer_set_endpoint_hidden as *const () as usize,
            producer_compute_endpoint_rank as *const () as usize,
            producer_get_reserved_zero as *const () as usize,
            producer_publish_endpoint as *const () as usize,
            producer_notify_default_endpoint_changed as *const () as usize,
            producer_notify_default_endpoint_changed_by_id as *const () as usize,
        ]
    })
}

fn produced_device_vtable() -> *const usize {
    register_vtable_once(&PRODUCED_DEVICE_VTBL, || {
        [
            prod_dev_qi as *const () as usize,
            prod_dev_add_ref as *const () as usize,
            prod_dev_release as *const () as usize,
            prod_dev_activate as *const () as usize,
            prod_dev_open_property_store as *const () as usize,
            prod_dev_get_id as *const () as usize,
            prod_dev_get_state as *const () as usize,
        ]
    })
}

fn produced_endpoint_vtable() -> *const usize {
    register_vtable_once(&PRODUCED_ENDPOINT_VTBL, || {
        [
            prod_ep_qi as *const () as usize,
            prod_ep_add_ref as *const () as usize,
            prod_ep_release as *const () as usize,
            prod_ep_get_data_flow as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Low-level checked guest, GUID, COM, and registry helpers
// ---------------------------------------------------------------------------

#[inline]
fn valid_out<T>(out: *mut T) -> bool {
    let len = size_of::<T>();
    !out.is_null()
        && guest_writable(out, len)
        && !PRODUCERS.overlaps_any(out as usize, len)
        && !PRODUCED_DEVICES.overlaps_any(out as usize, len)
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) < 0 {
        code as HRESULT
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn guid_from_bytes(b: &[u8; 16]) -> GUID {
    GUID::new(
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    )
}

fn format_guid_lower(g: &GUID) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn format_pkey_name(k: &PROPERTYKEY) -> String {
    format!("{},{}", format_guid_lower(&k.fmtid), k.pid)
}

unsafe fn utc_systemtime_bytes() -> [u8; 16] {
    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    GetSystemTime(&mut st);
    let fields = [
        st.wYear,
        st.wMonth,
        st.wDayOfWeek,
        st.wDay,
        st.wHour,
        st.wMinute,
        st.wSecond,
        st.wMilliseconds,
    ];
    let mut out = [0u8; 16];
    for (i, f) in fields.into_iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&f.to_le_bytes());
    }
    out
}

/// Retail `0x18001c22c`: computes externally visible `DEVICE_STATE_*` from raw
/// registry `DeviceState` (including internal override flags `0x10000000`,
/// `0x20000000`, `0x40000000`).
fn effective_device_state(raw: u32) -> u32 {
    if (raw & (STATE_FLAG_HIDDEN | STATE_FLAG_STAGING)) != 0 {
        DEVICE_STATE_NOTPRESENT
    } else if (raw & STATE_FLAG_DISABLED_OVERRIDE) != 0 {
        if (raw & STATE_MASK_LOW) == DEVICE_STATE_NOTPRESENT {
            DEVICE_STATE_NOTPRESENT
        } else {
            DEVICE_STATE_DISABLED
        }
    } else {
        raw
    }
}

fn flow_name(flow: u32) -> Option<&'static str> {
    match flow {
        0 => Some("Render"),
        1 => Some("Capture"),
        _ => None,
    }
}

unsafe fn co_alloc_wide_z(units: &[u16]) -> Result<*mut u16, HRESULT> {
    let byte_len = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(E_OUTOFMEMORY)?;
    let ptr = CoTaskMemAlloc(byte_len) as *mut u16;
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        write_unaligned(ptr.add(i), u);
    }
    write_unaligned(ptr.add(units.len()), 0);
    Ok(ptr)
}

unsafe fn release_com_checked(obj: *mut c_void) {
    if !obj.is_null() {
        if let Ok(rel) = validated_com_method(obj, 2) {
            let _ = crate::call_guest8(rel, obj as u64, 0, 0, 0, 0, 0, 0, 0);
        }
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

unsafe fn reg_open_hklm_w(subkey_w: &[u16], sam: u32) -> Result<HANDLE, u32> {
    let mut h: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        sam | KEY_WOW64_64KEY,
        &mut h,
    );
    if rc == err::ERROR_SUCCESS {
        Ok(h)
    } else {
        Err(rc)
    }
}

unsafe fn reg_query_dword(hkey: HANDLE, name: &str) -> Option<u32> {
    let name_w = to_wide_z(name);
    let mut ty = 0u32;
    let mut val = [0u8; 4];
    let mut cb = 4u32;
    let rc = RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        val.as_mut_ptr(),
        &mut cb,
    );
    if rc == err::ERROR_SUCCESS && ty == REG_DWORD && cb == 4 {
        Some(u32::from_le_bytes(val))
    } else {
        None
    }
}

unsafe fn reg_set_dword(hkey: HANDLE, name: &str, value: u32) -> Result<(), HRESULT> {
    let name_w = to_wide_z(name);
    let bytes = value.to_le_bytes();
    let rc = RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
    if rc == err::ERROR_SUCCESS {
        Ok(())
    } else {
        Err(hresult_from_win32(rc))
    }
}

unsafe fn reg_set_binary(hkey: HANDLE, name: &str, data: &[u8]) -> Result<(), HRESULT> {
    let name_w = to_wide_z(name);
    let rc = RegSetValueExW(
        hkey,
        name_w.as_ptr(),
        0,
        REG_BINARY,
        data.as_ptr(),
        data.len() as u32,
    );
    if rc == err::ERROR_SUCCESS {
        Ok(())
    } else {
        Err(hresult_from_win32(rc))
    }
}

unsafe fn reg_query_raw(hkey: HANDLE, name: &str) -> Result<Option<(u32, Vec<u8>)>, HRESULT> {
    let name_w = to_wide_z(name);
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = RegQueryValueExW(hkey, name_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut cb);
    if rc == err::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != err::ERROR_SUCCESS && rc != err::ERROR_MORE_DATA {
        return Err(hresult_from_win32(rc));
    }
    let len = cb as usize;
    if len > MAX_ROLE_VALUE_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    buf.resize(len, 0);
    let mut cb2 = cb;
    let mut ty2 = ty;
    let rc2 = RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty2,
        if buf.is_empty() {
            null_mut()
        } else {
            buf.as_mut_ptr()
        },
        &mut cb2,
    );
    if rc2 != err::ERROR_SUCCESS {
        return Err(hresult_from_win32(rc2));
    }
    buf.truncate((cb2 as usize).min(buf.len()));
    Ok(Some((ty2, buf)))
}

unsafe fn reg_restore_raw(hkey: HANDLE, name: &str, prev: Option<(u32, Vec<u8>)>) {
    let name_w = to_wide_z(name);
    match prev {
        Some((ty, data)) => {
            let _ = RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                ty,
                data.as_ptr(),
                data.len() as u32,
            );
        }
        None => {
            let _ = RegDeleteValueW(hkey, name_w.as_ptr());
        }
    }
}

/// Encodes a `VT_BLOB` or scalar `VT_UI8` property using the exact `REG_BINARY`
/// `[u16 vt, u16 0, u32 count, payload...]` layout read by `audio53::Ord4`.
unsafe fn reg_set_prop_binary(
    hkey_props: HANDLE,
    pkey: &PROPERTYKEY,
    vt: u16,
    payload: &[u8],
) -> Result<(), HRESULT> {
    let total = 8usize.checked_add(payload.len()).ok_or(E_OUTOFMEMORY)?;
    let mut encoded = Vec::new();
    encoded
        .try_reserve_exact(total)
        .map_err(|_| E_OUTOFMEMORY)?;
    encoded.extend_from_slice(&vt.to_le_bytes());
    encoded.extend_from_slice(&0u16.to_le_bytes());
    encoded.extend_from_slice(&1u32.to_le_bytes());
    encoded.extend_from_slice(payload);
    reg_set_binary(hkey_props, &format_pkey_name(pkey), &encoded)
}

// ---------------------------------------------------------------------------
// Notification packet builder & broadcaster (retail 0x43500 / 0x44038..0x44328)
// ---------------------------------------------------------------------------

unsafe fn send_endpoint_notification(
    event_type: u32,
    field_1c: u32,
    field_20: u32,
    id_units: &[u16],
    flags: u32,
) -> HRESULT {
    if id_units.len() > MAX_ENDPOINT_ID_CHARS {
        return E_INVALIDARG;
    }
    let id_bytes = (id_units.len() + 1) * 2;
    let cb_size = 0x38 + id_bytes;
    let mut pkt = Vec::new();
    if pkt.try_reserve_exact(cb_size).is_err() {
        return E_OUTOFMEMORY;
    }
    pkt.resize(cb_size, 0);
    pkt[0x00..0x04].copy_from_slice(&(cb_size as u32).to_le_bytes());
    pkt[0x04..0x08].copy_from_slice(&NOTIFY_MASK_ENDPOINT.to_le_bytes());
    pkt[0x18..0x1C].copy_from_slice(&event_type.to_le_bytes());
    pkt[0x1C..0x20].copy_from_slice(&field_1c.to_le_bytes());
    pkt[0x20..0x24].copy_from_slice(&field_20.to_le_bytes());
    pkt[0x30..0x34].copy_from_slice(&(id_bytes as u32).to_le_bytes());
    let mut dst = 0x34usize;
    for &u in id_units {
        pkt[dst..dst + 2].copy_from_slice(&u.to_le_bytes());
        dst += 2;
    }
    // Trailing UTF-16 NUL is already zeroed.
    Ord12_SendNotification(pkt.as_ptr(), flags)
}

unsafe fn broadcast_default_changed(
    flow: u32,
    role: u32,
    id_units: &[u16],
    flags: u32,
) -> HRESULT {
    let hr = send_endpoint_notification(NOTIFY_TYPE_DEFAULT_CHANGED, flow, role, id_units, flags);
    if hr < 0 {
        return hr;
    }
    if role == 1 {
        send_endpoint_notification(NOTIFY_TYPE_DEFAULT_CHANGED, flow, 0, id_units, flags)
    } else if role == 0 {
        send_endpoint_notification(NOTIFY_TYPE_DEFAULT_CHANGED, flow, 1, id_units, flags)
    } else {
        S_OK
    }
}

// ---------------------------------------------------------------------------
// Private 2-interface IMMDevice (+0x00) + IMMEndpoint (+0x08)
// ---------------------------------------------------------------------------

#[inline]
unsafe fn pin_device_iface(this: *mut c_void) -> Option<(*mut c_void, Arc<ProducedDeviceState>)> {
    PRODUCED_DEVICES.pin(this).map(|state| (this, state))
}

#[inline]
unsafe fn pin_endpoint_iface(this: *mut c_void) -> Option<(*mut c_void, Arc<ProducedDeviceState>)> {
    let base = (this as usize).checked_sub(size_of::<usize>())? as *mut c_void;
    PRODUCED_DEVICES.pin(base).map(|state| (base, state))
}

unsafe fn device_qi_obj(base: *mut c_void, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // Snapshot `riid` before zeroing `*out` in case `riid` and `out` alias.
    let raw_iid = guest_read::<16>(riid.cast());
    if !valid_out(out) || guest_write(out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let Ok(raw_iid) = raw_iid else {
        return E_POINTER;
    };
    let iid = guid_from_bytes(&raw_iid);
    let iface = if iid == IID_IUnknown || iid == IID_IMMDevice {
        base
    } else if iid == IID_IMMEndpoint {
        (base as *mut u8).add(size_of::<usize>()) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    if PRODUCED_DEVICES.add_ref(base) == 0 {
        return E_INVALIDARG;
    }
    if !valid_out(out) || guest_write(out, &(iface as usize).to_le_bytes()).is_err() {
        let _ = PRODUCED_DEVICES.release(base);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn prod_dev_qi(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some((base, _)) = pin_device_iface(this) else {
        if valid_out(out) {
            let _ = guest_write(out, &0usize.to_le_bytes());
        } else {
            return E_POINTER;
        }
        return E_INVALIDARG;
    };
    device_qi_obj(base, riid, out)
}

unsafe extern "win64" fn prod_dev_add_ref(this: *mut c_void) -> u32 {
    PRODUCED_DEVICES.add_ref(this)
}

unsafe extern "win64" fn prod_dev_release(this: *mut c_void) -> u32 {
    PRODUCED_DEVICES.release(this).0
}

unsafe extern "win64" fn prod_dev_activate(
    this: *mut c_void,
    riid: *const GUID,
    _ctx: u32,
    _params: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let raw_iid = guest_read::<16>(riid.cast());
    if !valid_out(out) || guest_write(out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    if pin_device_iface(this).is_none() {
        return E_INVALIDARG;
    }
    if raw_iid.is_err() {
        return E_POINTER;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn prod_dev_open_property_store(
    this: *mut c_void,
    stgm_access: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !valid_out(out) || guest_write(out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let Some((_, dev)) = pin_device_iface(this) else {
        return E_INVALIDARG;
    };
    let sam = match stgm_access {
        STGM_READ => KEY_READ,
        STGM_WRITE => KEY_WRITE,
        STGM_READWRITE => KEY_READ_WRITE,
        _ => return E_INVALIDARG,
    };
    let mut store: *mut c_void = null_mut();
    let hr = {
        let guard = dev.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.removed {
            return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
        }
        Ord4_CreateRegistryPropertyStore(dev.props_subkey_w.as_ptr(), sam, &mut store)
    };
    if hr < 0 {
        return hr;
    }
    if store.is_null() || validated_com_method(store, 2).is_err() {
        return E_FAIL;
    }
    if !valid_out(out) || guest_write(out, &(store as usize).to_le_bytes()).is_err() {
        release_com_checked(store);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn prod_dev_get_id(this: *mut c_void, out: *mut *mut u16) -> HRESULT {
    if !valid_out(out) || guest_write(out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let Some((_, dev)) = pin_device_iface(this) else {
        return E_INVALIDARG;
    };
    let ptr = match co_alloc_wide_z(&dev.id_units) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !valid_out(out) || guest_write(out, &(ptr as usize).to_le_bytes()).is_err() {
        CoTaskMemFree(ptr.cast());
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn prod_dev_get_state(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let Some((_, dev)) = pin_device_iface(this) else {
        return E_INVALIDARG;
    };
    let raw = {
        let guard = dev.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.removed {
            DEVICE_STATE_NOTPRESENT
        } else {
            match reg_open_hklm_w(&dev.reg_subkey_w, KEY_READ) {
                Ok(h) => {
                    let _g = RegKeyGuard(h);
                    reg_query_dword(h, "DeviceState").unwrap_or(DEVICE_STATE_NOTPRESENT)
                }
                Err(_) => DEVICE_STATE_NOTPRESENT,
            }
        }
    };
    let eff = effective_device_state(raw);
    if guest_write(out, &eff.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn prod_ep_qi(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some((base, _)) = pin_endpoint_iface(this) else {
        if valid_out(out) {
            let _ = guest_write(out, &0usize.to_le_bytes());
        } else {
            return E_POINTER;
        }
        return E_INVALIDARG;
    };
    device_qi_obj(base, riid, out)
}

unsafe extern "win64" fn prod_ep_add_ref(this: *mut c_void) -> u32 {
    let Some((base, _)) = pin_endpoint_iface(this) else {
        return 0;
    };
    PRODUCED_DEVICES.add_ref(base)
}

unsafe extern "win64" fn prod_ep_release(this: *mut c_void) -> u32 {
    let Some((base, _)) = pin_endpoint_iface(this) else {
        return 0;
    };
    PRODUCED_DEVICES.release(base).0
}

unsafe extern "win64" fn prod_ep_get_data_flow(this: *mut c_void, out: *mut u32) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let Some((_, dev)) = pin_endpoint_iface(this) else {
        return E_INVALIDARG;
    };
    if guest_write(out, &dev.flow.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Owned-device state-update & role-policy helpers (retail 0x1d4b8, 0x18dec)
// ---------------------------------------------------------------------------

unsafe fn pin_owned_device(
    producer: &ProducerState,
    p_device: *mut c_void,
) -> Result<Arc<ProducedDeviceState>, HRESULT> {
    if p_device.is_null() {
        return Err(E_POINTER);
    }
    let Some(dev) = PRODUCED_DEVICES.pin(p_device) else {
        return Err(E_INVALIDARG);
    };
    if dev.owner_producer_id != producer.id {
        return Err(E_INVALIDARG);
    }
    Ok(dev)
}

/// Retail `0x18001d4b8` (hardened): updates masked bits of `DeviceState` using
/// strictly the live owned device's private HKLM subkey, records
/// `PKEY_ENDPOINT_ACTIVE_TIME` directly when effective state becomes `ACTIVE`,
/// and dispatches `DeviceStateChanged` outside all locks.
unsafe fn update_owned_device_state_bits(
    dev: &ProducedDeviceState,
    clear_mask: u32,
    set_bits: u32,
    notify: bool,
) -> HRESULT {
    let changed_eff = {
        let guard = dev.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.removed {
            return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
        }
        let hkey = match reg_open_hklm_w(&dev.reg_subkey_w, KEY_READ_WRITE) {
            Ok(h) => h,
            Err(rc) => return hresult_from_win32(rc),
        };
        let _hg = RegKeyGuard(hkey);
        let old_raw = reg_query_dword(hkey, "DeviceState").unwrap_or(0);
        let new_raw = (old_raw & !clear_mask) | set_bits;
        if new_raw == old_raw {
            None
        } else {
            if let Err(hr) = reg_set_dword(hkey, "DeviceState", new_raw) {
                return hr;
            }
            let eff = effective_device_state(new_raw);
            if eff == DEVICE_STATE_ACTIVE {
                let mut ticks = 0u64;
                if QueryUnbiasedInterruptTime(&mut ticks) != 0 {
                    if let Ok(h_props) = reg_open_hklm_w(&dev.props_subkey_w, KEY_WRITE) {
                        let _pg = RegKeyGuard(h_props);
                        let _ = reg_set_prop_binary(
                            h_props,
                            &PKEY_ENDPOINT_ACTIVE_TIME,
                            VT_UI8,
                            &ticks.to_le_bytes(),
                        );
                    }
                }
            }
            Some(eff)
        }
    };

    if notify {
        if let Some(eff) = changed_eff {
            let _ = send_endpoint_notification(NOTIFY_TYPE_STATE_CHANGED, eff, 0, &dev.id_units, 0);
        }
    }
    S_OK
}

/// Retail `0x180018dec` + `0x18003718f` (hardened): reads optional
/// `PKEY_ENDPOINT_ROLE_POLICY` directly from the live owned device's private
/// `\Properties` HKLM subkey without invoking external COM callbacks.
unsafe fn is_role_disallowed_by_policy(
    props_subkey_w: &[u16],
    flow: u32,
    role: u32,
) -> Result<bool, HRESULT> {
    let hkey = match reg_open_hklm_w(props_subkey_w, KEY_READ) {
        Ok(h) => h,
        Err(rc) if rc == err::ERROR_FILE_NOT_FOUND => return Ok(false),
        Err(rc) => return Err(hresult_from_win32(rc)),
    };
    let _hg = RegKeyGuard(hkey);
    let val_name_w = to_wide_z(&format_pkey_name(&PKEY_ENDPOINT_ROLE_POLICY));
    let mut ty = 0u32;
    let mut buf = [0u8; 16];
    let mut cb = buf.len() as u32;
    let rc = RegQueryValueExW(
        hkey,
        val_name_w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if rc == err::ERROR_FILE_NOT_FOUND || rc == err::ERROR_MORE_DATA {
        return Ok(false);
    }
    if rc != err::ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    let mask = if ty == REG_DWORD && cb == 4 {
        u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])
    } else if ty == REG_BINARY && cb == 12 && u16::from_le_bytes([buf[0], buf[1]]) == VT_UI4 {
        u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]])
    } else {
        return Ok(false);
    };
    let role_disallowed = match role {
        0 => (mask & 0x01) == 0,
        1 => (mask & 0x02) == 0,
        2 => (mask & 0x04) == 0,
        _ => false,
    };
    let flow_disallowed =
        ((mask & 0x100) != 0 && flow != 0) || ((mask & 0x200) != 0 && flow != 1);
    Ok(role_disallowed || flow_disallowed)
}

// ---------------------------------------------------------------------------
// DefaultDeviceHeuristics rank computation (retail slot[9] -> 0x4762c)
// ---------------------------------------------------------------------------

struct ExceptionRule {
    priority: i32,
    rank_value: u32,
    exc_type: u32,
    factor_masks: [u32; 5], // Factor_1..Factor_5 (default 0xFFFFFFFF)
    guids: Vec<GUID>,
}

unsafe fn open_heuristics_key(
    hkey_base: HANDLE,
    suffix: &str,
) -> Result<Option<HANDLE>, HRESULT> {
    let candidates: [(HANDLE, Option<String>); 3] = if hkey_base.is_null() {
        [
            (
                HKEY_LOCAL_MACHINE,
                Some(format!("{HEURISTICS_HKLM_BASE}\\OEM\\{suffix}")),
            ),
            (
                HKEY_LOCAL_MACHINE,
                Some(format!("{HEURISTICS_HKLM_BASE}\\Default\\{suffix}")),
            ),
            (null_mut(), None),
        ]
    } else {
        [
            (hkey_base, Some(format!("{HEURISTICS_REL_BASE}\\OEM\\{suffix}"))),
            (
                hkey_base,
                Some(format!("{HEURISTICS_REL_BASE}\\Default\\{suffix}")),
            ),
            (hkey_base, Some(format!("{HEURISTICS_REL_BASE}\\{suffix}"))),
        ]
    };
    for (root, path_opt) in candidates {
        let Some(path) = path_opt else {
            continue;
        };
        let path_w = to_wide_z(&path);
        let mut h: HANDLE = null_mut();
        let rc = RegOpenKeyExW(root, path_w.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut h);
        if rc == err::ERROR_SUCCESS {
            return Ok(Some(h));
        }
        if rc != err::ERROR_FILE_NOT_FOUND {
            return Err(hresult_from_win32(rc));
        }
    }
    Ok(None)
}

unsafe fn load_exception_rule(hkey: HANDLE, priority: i32) -> Result<Option<ExceptionRule>, HRESULT> {
    let Some(rank_value) = reg_query_dword(hkey, "RankValue") else {
        return Ok(None);
    };
    let Some(exc_type) = reg_query_dword(hkey, "ExceptionType") else {
        return Ok(None);
    };
    let mut factor_masks = [u32::MAX; 5];
    for (idx, &val_name) in EXCEPTION_FACTOR_NAMES.iter().enumerate() {
        let sub_w = to_wide_z(&format!("Factor_{}", idx + 1));
        let mut sub_h: HANDLE = null_mut();
        if RegOpenKeyExW(
            hkey,
            sub_w.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut sub_h,
        ) == err::ERROR_SUCCESS
        {
            let _sg = RegKeyGuard(sub_h);
            if let Some(m) = reg_query_dword(sub_h, val_name) {
                factor_masks[idx] = m;
            }
        }
    }
    let mut guids = Vec::new();
    let f0_w = to_wide_z("Factor_0");
    let mut f0_h: HANDLE = null_mut();
    if RegOpenKeyExW(
        hkey,
        f0_w.as_ptr(),
        0,
        KEY_READ | KEY_WOW64_64KEY,
        &mut f0_h,
    ) == err::ERROR_SUCCESS
    {
        let _f0g = RegKeyGuard(f0_h);
        let mut n_vals = 0u32;
        if RegQueryInfoKeyW(
            f0_h,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut n_vals,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) == err::ERROR_SUCCESS
        {
            let limit = n_vals.min(MAX_EXCEPTION_GUIDS);
            guids
                .try_reserve(limit as usize)
                .map_err(|_| E_OUTOFMEMORY)?;
            for i in 0..limit {
                let mut name_buf = [0u16; 40];
                let mut cch = name_buf.len() as u32;
                if RegEnumValueW(
                    f0_h,
                    i,
                    name_buf.as_mut_ptr(),
                    &mut cch,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) == err::ERROR_SUCCESS
                {
                    let len = cch as usize;
                    if len == 0 || len >= name_buf.len() {
                        continue;
                    }
                    name_buf[len] = 0;
                    let mut raw_g = [0u8; 16];
                    if CLSIDFromString(name_buf.as_ptr(), raw_g.as_mut_ptr()) >= 0 {
                        guids.push(guid_from_bytes(&raw_g));
                    }
                }
            }
        }
    }
    Ok(Some(ExceptionRule {
        priority,
        rank_value,
        exc_type,
        factor_masks,
        guids,
    }))
}

fn match_exception(rules: &[ExceptionRule], factors: &[[u8; 20]; 7]) -> Option<(u32, u32)> {
    let f_status = |i: usize| {
        u32::from_le_bytes([factors[i][0], factors[i][1], factors[i][2], factors[i][3]])
    };
    let f_u32 = |i: usize| {
        u32::from_le_bytes([factors[i][4], factors[i][5], factors[i][6], factors[i][7]])
    };
    let f0_guid = {
        let mut gb = [0u8; 16];
        gb.copy_from_slice(&factors[0][4..20]);
        guid_from_bytes(&gb)
    };

    'rules: for rule in rules {
        // Factor 1 (FormFactor), Factor 2 (BusType), Factor 4 (GenLocation), Factor 5 (GeoLocation): bit tests.
        for &(fi, mi) in &[(1usize, 0usize), (2, 1), (4, 3), (5, 4)] {
            if f_status(fi) != 8 {
                let bit = f_u32(fi);
                if bit >= 32 || (rule.factor_masks[mi] & (1u32 << bit)) == 0 {
                    continue 'rules;
                }
            }
        }
        // Factor 3 (JackDetection): bitmask overlap.
        if f_status(3) != 8 && (rule.factor_masks[2] & f_u32(3)) == 0 {
            continue 'rules;
        }
        // Factor 0 (GUID): empty list or GUID_NULL wildcard or exact match.
        if f_status(0) != 8 && !rule.guids.is_empty() {
            let matched = rule.guids.iter().any(|&g| g == GUID_NULL || g == f0_guid);
            if !matched {
                continue 'rules;
            }
        }
        return Some((rule.exc_type, rule.rank_value));
    }
    None
}

unsafe fn query_reg_dword_value(
    hkey: HANDLE,
    subkey: Option<&str>,
    value_name: &str,
) -> Result<Option<u32>, HRESULT> {
    let sub_w = subkey.map(to_wide_z);
    let val_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut data = 0u32;
    let mut cb = 4u32;
    let rc = RegGetValueW(
        hkey,
        sub_w.as_ref().map_or(null(), |v| v.as_ptr()),
        val_w.as_ptr(),
        RRF_RT_REG_DWORD | RRF_RT_REG_BINARY,
        &mut ty,
        std::ptr::addr_of_mut!(data).cast(),
        &mut cb,
    );
    if rc == err::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != err::ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    if cb != 4 {
        return Ok(None);
    }
    Ok(Some(data))
}

unsafe fn factor_lookup_names(
    factor_idx: usize,
    flow: u32,
    entry: &[u8; 20],
) -> Result<Option<(Option<&'static str>, String)>, HRESULT> {
    let val = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
    match factor_idx {
        0 => {
            let mut g_buf = [0u16; 64];
            let len = StringFromGUID2(
                entry[4..20].as_ptr(),
                g_buf.as_mut_ptr(),
                g_buf.len() as i32,
            );
            if len <= 1 || (len as usize) > g_buf.len() {
                return Err(E_FAIL);
            }
            let s = String::from_utf16(&g_buf[..(len as usize - 1)]).map_err(|_| E_FAIL)?;
            if s.contains('\\') || s.contains('\0') {
                return Err(E_FAIL);
            }
            Ok(Some((None, s)))
        }
        1 => {
            let sub = flow_name(flow).ok_or(E_INVALIDARG)?;
            let name = FORM_FACTORS.get(val as usize).ok_or(E_INVALIDARG)?;
            Ok(Some((Some(sub), (*name).to_string())))
        }
        2 => {
            let name = BUS_TYPES.get(val as usize).ok_or(E_INVALIDARG)?;
            Ok(Some((None, (*name).to_string())))
        }
        3 => {
            let name = if (val & 2) != 0 {
                "Support"
            } else {
                "NotSupport"
            };
            Ok(Some((None, name.to_string())))
        }
        4 => {
            let name = GEN_LOCATIONS.get(val as usize).ok_or(E_INVALIDARG)?;
            Ok(Some((None, (*name).to_string())))
        }
        5 => {
            let name = GEO_LOCATIONS
                .get(val as usize)
                .and_then(|o| *o)
                .ok_or(E_INVALIDARG)?;
            Ok(Some((None, name.to_string())))
        }
        6 => {
            let name = if val != 0 { "Support" } else { "NotSupport" };
            Ok(Some((None, name.to_string())))
        }
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn compute_rank_impl(
    hkey_base: HANDLE,
    role: u32,
    flow: u32,
    p_factors: *const u8,
    pdw_rank: *mut u32,
) -> HRESULT {
    if p_factors.is_null() || role >= 3 || flow_name(flow).is_none() {
        return E_INVALIDARG;
    }
    if !valid_out(pdw_rank) {
        return E_POINTER;
    }
    let mut factors = [[0u8; 20]; 7];
    for (i, slot) in factors.iter_mut().enumerate() {
        let Ok(bytes) = guest_read::<20>(p_factors.wrapping_add(i * 20)) else {
            return E_POINTER;
        };
        *slot = bytes;
    }

    // 1. Evaluate DefaultDeviceHeuristics Exceptions table (retail 0x46db4).
    let exc_match = match open_heuristics_key(hkey_base, &format!("Role_{role}\\Exceptions")) {
        Ok(Some(h)) => {
            let _hg = RegKeyGuard(h);
            let mut n_sub = 0u32;
            let mut rules = Vec::new();
            if RegQueryInfoKeyW(
                h,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut n_sub,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            ) == err::ERROR_SUCCESS
            {
                let limit = n_sub.min(MAX_EXCEPTIONS);
                if rules.try_reserve(limit as usize).is_err() {
                    return E_OUTOFMEMORY;
                }
                for idx in 0..limit {
                    let mut name_buf = [0u16; 16];
                    let mut cch = name_buf.len() as u32;
                    if RegEnumKeyExW(
                        h,
                        idx,
                        name_buf.as_mut_ptr(),
                        &mut cch,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    ) != err::ERROR_SUCCESS
                    {
                        continue;
                    }
                    let len = cch as usize;
                    if len == 0 || len >= name_buf.len() {
                        continue;
                    }
                    name_buf[len] = 0;
                    let Ok(name_s) = String::from_utf16(&name_buf[..len]) else {
                        continue;
                    };
                    let Ok(prio) = name_s.trim().parse::<i32>() else {
                        continue;
                    };
                    if !(0..0xFF).contains(&prio) {
                        continue;
                    }
                    let mut sub_h: HANDLE = null_mut();
                    if RegOpenKeyExW(
                        h,
                        name_buf.as_ptr(),
                        0,
                        KEY_READ | KEY_WOW64_64KEY,
                        &mut sub_h,
                    ) == err::ERROR_SUCCESS
                    {
                        let _sg = RegKeyGuard(sub_h);
                        match load_exception_rule(sub_h, prio) {
                            Ok(Some(rule)) => rules.push(rule),
                            Ok(None) => {}
                            Err(hr) => return hr,
                        }
                    }
                }
            }
            // Retail 0x4754c sorts descending by rule priority.
            rules.sort_by(|a, b| b.priority.cmp(&a.priority));
            match_exception(&rules, &factors)
        }
        Ok(None) => None,
        Err(hr) => return hr,
    };

    let (base, skip_factors) = match exc_match {
        Some((0, _)) => (0xA000_0000u32, false),
        Some((1, _)) => (0x2000_0000u32, false),
        Some((2, _)) => (0xD000_0000u32, true),
        Some((3, _)) => (0x2000_0000u32, true),
        _ => (0x6000_0000u32, false),
    };

    let mut weighted_sum = 0u32;
    if !skip_factors {
        for (fi, entry) in factors.iter().enumerate() {
            let status = u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
            if status == 8 {
                continue;
            }
            let hkey = match open_heuristics_key(hkey_base, &format!("Role_{role}\\Factor_{fi}")) {
                Ok(Some(h)) => h,
                Ok(None) => continue,
                Err(hr) => return hr,
            };
            let _hg = RegKeyGuard(hkey);
            let weight = match query_reg_dword_value(hkey, None, "WeightFactor") {
                Ok(Some(w)) => w,
                Ok(None) => continue,
                Err(hr) => return hr,
            };
            let Some((sub, val_name)) = (match factor_lookup_names(fi, flow, entry) {
                Ok(v) => v,
                Err(hr) => return hr,
            }) else {
                continue;
            };
            let rank = match query_reg_dword_value(hkey, sub, &val_name) {
                Ok(Some(r)) => r,
                Ok(None) => 0,
                Err(hr) => return hr,
            };
            weighted_sum = weighted_sum.wrapping_add(weight.wrapping_mul(rank));
        }
        if weighted_sum >= 0x4000_0000 {
            weighted_sum = 0x3FFF_FFFF;
        }
    }

    let final_rank = base.wrapping_add(weighted_sum);
    if !valid_out(pdw_rank) || guest_write(pdw_rank, &final_rank.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IMMDeviceProducer COM methods (retail CLSID 06cca63e, IID 8079001f, vtbl 0x529e8)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn producer_qi(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    let raw_iid = guest_read::<16>(riid.cast());
    if !valid_out(out) || guest_write(out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    if PRODUCERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    let Ok(raw_iid) = raw_iid else {
        return E_POINTER;
    };
    let iid = guid_from_bytes(&raw_iid);
    if iid == IID_IUnknown || iid == IID_IMMDEVICE_PRODUCER {
        if PRODUCERS.add_ref(this) == 0 {
            return E_INVALIDARG;
        }
        if !valid_out(out) || guest_write(out, &(this as usize).to_le_bytes()).is_err() {
            let _ = PRODUCERS.release(this);
            return E_POINTER;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn producer_add_ref(this: *mut c_void) -> u32 {
    PRODUCERS.add_ref(this)
}

unsafe extern "win64" fn producer_release(this: *mut c_void) -> u32 {
    PRODUCERS.release(this).0
}

/// Retail slot[3] (`0x180041900`): creates a staged guest-local audio endpoint
/// in virtual HKLM and returns its private 2-interface `IMMDevice` pointer.
unsafe extern "win64" fn producer_create_endpoint(
    this: *mut c_void,
    flow: u32,
    initially_enabled: BOOL,
    pp_device: *mut *mut c_void,
) -> HRESULT {
    if !valid_out(pp_device) || guest_write(pp_device, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(flow_s) = flow_name(flow) else {
        return E_INVALIDARG;
    };

    let mut raw_guid = [0u8; 16];
    let hr_guid = CoCreateGuid(raw_guid.as_mut_ptr());
    if hr_guid < 0 {
        return hr_guid;
    }
    let guid = guid_from_bytes(&raw_guid);
    if guid == GUID_NULL {
        return E_FAIL;
    }
    let guid_str = format_guid_lower(&guid);
    let id_str = format!("{{0.0.{flow}.00000000}}.{guid_str}");
    let id_units: Vec<u16> = id_str.encode_utf16().collect();
    let reg_subkey = format!("{MMDEVICES_BASE}\\Audio\\{flow_s}\\{guid_str}");
    let reg_subkey_w = to_wide_z(&reg_subkey);
    let props_subkey_w = to_wide_z(&format!("{reg_subkey}\\Properties"));

    let mut h_dev: HANDLE = null_mut();
    let mut disp = 0u32;
    let rc_dev = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        reg_subkey_w.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ_WRITE | KEY_WOW64_64KEY,
        null_mut(),
        &mut h_dev,
        &mut disp,
    );
    if rc_dev != err::ERROR_SUCCESS {
        return hresult_from_win32(rc_dev);
    }
    let h_dev_guard = RegKeyGuard(h_dev);
    if disp != REG_CREATED_NEW_KEY {
        return E_FAIL;
    }

    let mut allocated_dev: *mut c_void = null_mut();
    let init_res = (|| -> Result<(), HRESULT> {
        let props_leaf = to_wide_z("Properties");
        let mut h_props: HANDLE = null_mut();
        let rc_props = RegCreateKeyExW(
            h_dev,
            props_leaf.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_WRITE | KEY_WOW64_64KEY,
            null_mut(),
            &mut h_props,
            null_mut(),
        );
        if rc_props != err::ERROR_SUCCESS {
            return Err(hresult_from_win32(rc_props));
        }
        let h_props_guard = RegKeyGuard(h_props);

        // Retail 0x41b02..0x41b22: initial DeviceState = staged + NOTPRESENT (+ disabled override if !enabled).
        let init_raw = STATE_FLAG_STAGING
            | DEVICE_STATE_NOTPRESENT
            | if initially_enabled == 0 {
                STATE_FLAG_DISABLED_OVERRIDE
            } else {
                0
            };
        reg_set_dword(h_dev, "DeviceState", init_raw)?;

        // Retail 0x41b5e..0x41c21: write creation UTC SYSTEMTIME into PKEY_ENDPOINT_CREATED_TIME.
        let st_bytes = utc_systemtime_bytes();
        reg_set_prop_binary(h_props, &PKEY_ENDPOINT_CREATED_TIME, VT_BLOB, &st_bytes)?;
        drop(h_props_guard);

        let dev_state = ProducedDeviceState::new(
            producer.id,
            flow,
            id_units.clone(),
            reg_subkey_w.clone(),
            props_subkey_w,
        );
        let dev_ptr = PRODUCED_DEVICES.alloc_interfaces(
            [produced_device_vtable(), produced_endpoint_vtable()],
            dev_state,
        )?;
        allocated_dev = dev_ptr;

        if !valid_out(pp_device) || guest_write(pp_device, &(dev_ptr as usize).to_le_bytes()).is_err()
        {
            return Err(E_POINTER);
        }
        Ok(())
    })();

    drop(h_dev_guard);
    if let Err(hr) = init_res {
        if !allocated_dev.is_null() {
            drop(PRODUCED_DEVICES.revoke(allocated_dev));
        }
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, reg_subkey_w.as_ptr());
        if valid_out(pp_device) {
            let _ = guest_write(pp_device, &0usize.to_le_bytes());
        }
        return hr;
    }

    let _ = send_endpoint_notification(
        NOTIFY_TYPE_STATE_CHANGED,
        DEVICE_STATE_NOTPRESENT,
        0,
        &id_units,
        0,
    );
    S_OK
}

/// Retail slot[4] (`0x180042310`): deletes the live owned endpoint's HKLM
/// subtree, marks it removed, and broadcasts `DeviceStateChanged`/`DeviceRemoved`.
unsafe extern "win64" fn producer_remove_endpoint(
    this: *mut c_void,
    p_device: *mut c_void,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };

    let state_changed_eff = {
        let mut guard = dev.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.removed {
            return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
        }
        let old_raw = match reg_open_hklm_w(&dev.reg_subkey_w, KEY_READ) {
            Ok(h) => {
                let _hg = RegKeyGuard(h);
                reg_query_dword(h, "DeviceState").unwrap_or(0)
            }
            Err(rc) => return hresult_from_win32(rc),
        };
        let new_raw = (old_raw & !STATE_MASK_LOW) | DEVICE_STATE_NOTPRESENT;
        let rc = RegDeleteTreeW(HKEY_LOCAL_MACHINE, dev.reg_subkey_w.as_ptr());
        if rc != err::ERROR_SUCCESS {
            return hresult_from_win32(rc);
        }
        guard.removed = true;
        if new_raw != old_raw {
            Some(effective_device_state(new_raw))
        } else {
            None
        }
    };

    if let Some(eff) = state_changed_eff {
        let _ = send_endpoint_notification(NOTIFY_TYPE_STATE_CHANGED, eff, 0, &dev.id_units, 0);
    }
    let _ = send_endpoint_notification(NOTIFY_TYPE_DEVICE_REMOVED, 0, 0, &dev.id_units, 0);
    S_OK
}

/// Retail slot[5] (`0x1800425f0`): sets the guest-local default audio endpoint
/// timestamp (`Role:<role>`, coupling `eConsole` <-> `eMultimedia` with rollback)
/// and broadcasts `DefaultDeviceChanged` (`type=4`).
unsafe extern "win64" fn producer_set_default_endpoint(
    this: *mut c_void,
    p_device: *mut c_void,
    role: u32,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if role >= 3 {
        return E_INVALIDARG;
    }

    {
        let guard = dev.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.removed {
            return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
        }
        match is_role_disallowed_by_policy(&dev.props_subkey_w, dev.flow, role) {
            Ok(true) => return E_FAIL,
            Ok(false) => {}
            Err(hr) => return hr,
        }
        let hkey = match reg_open_hklm_w(&dev.reg_subkey_w, KEY_READ_WRITE) {
            Ok(h) => h,
            Err(rc) => return hresult_from_win32(rc),
        };
        let _hg = RegKeyGuard(hkey);
        let raw_state = reg_query_dword(hkey, "DeviceState").unwrap_or(DEVICE_STATE_NOTPRESENT);
        if effective_device_state(raw_state) != DEVICE_STATE_ACTIVE {
            return E_INVALIDARG;
        }
        let st_bytes = utc_systemtime_bytes();
        let primary_name = format!("Role:{role:x}");
        let coupled_name = match role {
            0 => Some("Role:1"),
            1 => Some("Role:0"),
            _ => None,
        };
        let prev_primary = match reg_query_raw(hkey, &primary_name) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        if let Err(hr) = reg_set_binary(hkey, &primary_name, &st_bytes) {
            return hr;
        }
        if let Some(coupled) = coupled_name {
            if let Err(hr) = reg_set_binary(hkey, coupled, &st_bytes) {
                reg_restore_raw(hkey, &primary_name, prev_primary);
                return hr;
            }
        }
    }

    let _ = broadcast_default_changed(dev.flow, role, &dev.id_units, 0);
    S_OK
}

/// Retail slot[6] (`0x18001d460`): sets endpoint state nibble (`1|2|4|8`).
unsafe extern "win64" fn producer_set_endpoint_state(
    this: *mut c_void,
    p_device: *mut c_void,
    new_state: u32,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if new_state > 8 || (0x116u32 & (1u32 << new_state)) == 0 {
        return E_INVALIDARG;
    }
    update_owned_device_state_bits(&dev, STATE_MASK_LOW, new_state, true)
}

/// Retail slot[7] (`0x180041db0`): clears (`enable != 0`) or sets (`enable == 0`)
/// the `0x10000000` disabled-override flag.
unsafe extern "win64" fn producer_set_endpoint_enabled(
    this: *mut c_void,
    p_device: *mut c_void,
    enable: BOOL,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let bits = if enable != 0 {
        0
    } else {
        STATE_FLAG_DISABLED_OVERRIDE
    };
    update_owned_device_state_bits(&dev, STATE_FLAG_DISABLED_OVERRIDE, bits, true)
}

/// Retail slot[8] (`0x180042210`): sets (`hidden != 0`) or clears (`hidden == 0`)
/// the `0x20000000` hidden flag.
unsafe extern "win64" fn producer_set_endpoint_hidden(
    this: *mut c_void,
    p_device: *mut c_void,
    hidden: BOOL,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let bits = if hidden != 0 { STATE_FLAG_HIDDEN } else { 0 };
    update_owned_device_state_bits(&dev, STATE_FLAG_HIDDEN, bits, true)
}

/// Retail slot[9] (`0x180042150` -> `0x18004762c`): computes endpoint default
/// preference rank from guest-local `DefaultDeviceHeuristics` registry rules.
unsafe extern "win64" fn producer_compute_endpoint_rank(
    this: *mut c_void,
    hkey_base: HANDLE,
    role: u32,
    flow: u32,
    p_factors: *const u8,
    pdw_rank: *mut u32,
) -> HRESULT {
    if PRODUCERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    compute_rank_impl(hkey_base, role, flow, p_factors, pdw_rank)
}

/// Retail slot[10] (`0x1800279e0`): writes `0` to `*out` and returns `S_OK`.
unsafe extern "win64" fn producer_get_reserved_zero(
    this: *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    if PRODUCERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if guest_write(out, &0u32.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

/// Retail slot[11] (`0x180041e40`): clears staging bit `0x40000000` and
/// broadcasts `DeviceAdded` (`type=2`).
unsafe extern "win64" fn producer_publish_endpoint(
    this: *mut c_void,
    p_device: *mut c_void,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let hr = update_owned_device_state_bits(&dev, STATE_FLAG_STAGING, 0, true);
    if hr < 0 {
        return hr;
    }
    let _ = send_endpoint_notification(NOTIFY_TYPE_DEVICE_ADDED, 0, 0, &dev.id_units, 0);
    S_OK
}

/// Retail slot[12] (`0x1800424a0`): broadcasts `DefaultDeviceChanged` for a
/// live owned endpoint using its private flow and ID.
unsafe extern "win64" fn producer_notify_default_endpoint_changed(
    this: *mut c_void,
    p_device: *mut c_void,
    role: u32,
    flags: u32,
) -> HRESULT {
    let Some(producer) = PRODUCERS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_device.is_null() || role >= 3 {
        return E_INVALIDARG;
    }
    let dev = match pin_owned_device(&producer, p_device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if dev.is_removed() {
        return hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
    }
    broadcast_default_changed(dev.flow, role, &dev.id_units, flags)
}

/// Retail slot[13] (`0x180042290`): broadcasts `DefaultDeviceChanged` for
/// `(flow, role, id, flags)` with `eConsole` <-> `eMultimedia` coupling.
unsafe extern "win64" fn producer_notify_default_endpoint_changed_by_id(
    this: *mut c_void,
    flow: u32,
    role: u32,
    id: LPCWSTR,
    flags: u32,
) -> HRESULT {
    if PRODUCERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if flow_name(flow).is_none() || role >= 3 {
        return E_INVALIDARG;
    }
    let id_units = if id.is_null() {
        Vec::new()
    } else {
        match guest_wide(id, MAX_ENDPOINT_ID_CHARS) {
            Ok(u) => u,
            Err(e) => {
                return if e == err::ERROR_NOACCESS {
                    E_POINTER
                } else {
                    E_INVALIDARG
                };
            }
        }
    };
    broadcast_default_changed(flow, role, &id_units, flags)
}

// ---------------------------------------------------------------------------
// Exported ordinal #6 entry point (RVA 0x40ee0)
// ---------------------------------------------------------------------------

/// `mmdevapi.dll` ordinal `#6` (RVA `0x40ee0`): instantiates the guest-local
/// `IMMDeviceProducer` COM object (`CLSID {06cca63e-9941-441b-b004-39f999ada412}`,
/// `IID {8079001f-4cbb-4eb9-85df-a7e5eb250e7d}`).
pub unsafe extern "win64" fn Ord6_CreateDeviceProducer(pp_out: *mut *mut c_void) -> HRESULT {
    if !valid_out(pp_out) || guest_write(pp_out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let state = ProducerState::new();
    let obj = match PRODUCERS.alloc(producer_vtable(), state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !valid_out(pp_out) || guest_write(pp_out, &(obj as usize).to_le_bytes()).is_err() {
        drop(PRODUCERS.revoke(obj));
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::audio53::{
        DllCanUnloadNow, Ord10_RegisterNotificationClient, Ord11_UnregisterNotificationClient,
        Ord7_GetEndpointType, Ord9_GetEndpointInstanceId,
    };
    use super::*;
    use crate::audio::com::register_vtbl_struct;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release, com_call_slot, Guid};
    use crate::misc::ole32::PropVariantClear;
    use crate::types::{FALSE, S_FALSE, TRUE};
    use std::sync::atomic::AtomicU32;

    static ORD285_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[repr(C)]
    struct TestSinkVtbl {
        qi: unsafe extern "win64" fn(*mut TestSink, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut TestSink) -> u32,
        release: unsafe extern "win64" fn(*mut TestSink) -> u32,
        on_notify: unsafe extern "win64" fn(*mut TestSink, *const u8) -> HRESULT,
    }

    #[repr(C)]
    struct TestSink {
        vtbl: &'static TestSinkVtbl,
        refs: u32,
        events: Vec<(u32, u32, u32, u64, String)>,
    }

    unsafe extern "win64" fn sink_qi(
        _this: *mut TestSink,
        _riid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            *out = null_mut();
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn sink_add_ref(this: *mut TestSink) -> u32 {
        (*this).refs += 1;
        (*this).refs
    }

    unsafe extern "win64" fn sink_release(this: *mut TestSink) -> u32 {
        (*this).refs -= 1;
        (*this).refs
    }

    unsafe extern "win64" fn sink_on_notify(this: *mut TestSink, pkt: *const u8) -> HRESULT {
        let cb = u32::from_le_bytes([*pkt, *pkt.add(1), *pkt.add(2), *pkt.add(3)]) as usize;
        let mask = u32::from_le_bytes([*pkt.add(4), *pkt.add(5), *pkt.add(6), *pkt.add(7)]);
        assert_eq!(mask, NOTIFY_MASK_ENDPOINT);
        let flags =
            u64::from_le_bytes(std::slice::from_raw_parts(pkt.add(0x10), 8).try_into().unwrap());
        let ev_type =
            u32::from_le_bytes(std::slice::from_raw_parts(pkt.add(0x18), 4).try_into().unwrap());
        let f1c =
            u32::from_le_bytes(std::slice::from_raw_parts(pkt.add(0x1C), 4).try_into().unwrap());
        let f20 =
            u32::from_le_bytes(std::slice::from_raw_parts(pkt.add(0x20), 4).try_into().unwrap());
        let id_bytes =
            u32::from_le_bytes(std::slice::from_raw_parts(pkt.add(0x30), 4).try_into().unwrap())
                as usize;
        assert!(0x34 + id_bytes <= cb);
        let raw_id = std::slice::from_raw_parts(pkt.add(0x34), id_bytes);
        let mut units: Vec<u16> = raw_id
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        let id = String::from_utf16_lossy(&units);
        (*this).events.push((ev_type, f1c, f20, flags, id));
        S_OK
    }

    static TEST_SINK_VTBL: TestSinkVtbl = TestSinkVtbl {
        qi: sink_qi,
        add_ref: sink_add_ref,
        release: sink_release,
        on_notify: sink_on_notify,
    };

    #[allow(dead_code)]
    #[repr(C)]
    struct FakeDeviceVtbl {
        qi: unsafe extern "win64" fn(*mut FakeDevice, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut FakeDevice) -> u32,
        release: unsafe extern "win64" fn(*mut FakeDevice) -> u32,
        activate: unsafe extern "win64" fn(
            *mut FakeDevice,
            *const GUID,
            u32,
            *const u8,
            *mut *mut c_void,
        ) -> HRESULT,
        open_store: unsafe extern "win64" fn(*mut FakeDevice, u32, *mut *mut c_void) -> HRESULT,
        get_id: unsafe extern "win64" fn(*mut FakeDevice, *mut *mut u16) -> HRESULT,
        get_state: unsafe extern "win64" fn(*mut FakeDevice, *mut u32) -> HRESULT,
    }

    #[repr(C)]
    struct FakeDevice {
        #[allow(dead_code)]
        vtbl: &'static FakeDeviceVtbl,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn fake_dev_qi(
        this: *mut FakeDevice,
        _riid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        if !out.is_null() {
            *out = this.cast();
        }
        S_OK
    }

    unsafe extern "win64" fn fake_dev_add_ref(this: *mut FakeDevice) -> u32 {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        2
    }

    unsafe extern "win64" fn fake_dev_release(this: *mut FakeDevice) -> u32 {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        1
    }

    unsafe extern "win64" fn fake_dev_activate(
        this: *mut FakeDevice,
        _riid: *const GUID,
        _ctx: u32,
        _params: *const u8,
        out: *mut *mut c_void,
    ) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        if !out.is_null() {
            *out = null_mut();
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn fake_dev_open_store(
        this: *mut FakeDevice,
        _access: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        if !out.is_null() {
            *out = null_mut();
        }
        E_FAIL
    }

    unsafe extern "win64" fn fake_dev_get_id(this: *mut FakeDevice, out: *mut *mut u16) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        if !out.is_null() {
            let units: Vec<u16> =
                "{0.0.0.00000000}.{deadbeef-0000-0000-0000-000000000285}"
                    .encode_utf16()
                    .collect();
            *out = co_alloc_wide_z(&units).unwrap();
        }
        S_OK
    }

    unsafe extern "win64" fn fake_dev_get_state(this: *mut FakeDevice, out: *mut u32) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        if !out.is_null() {
            *out = DEVICE_STATE_ACTIVE;
        }
        S_OK
    }

    static FAKE_DEVICE_VTBL: FakeDeviceVtbl = FakeDeviceVtbl {
        qi: fake_dev_qi,
        add_ref: fake_dev_add_ref,
        release: fake_dev_release,
        activate: fake_dev_activate,
        open_store: fake_dev_open_store,
        get_id: fake_dev_get_id,
        get_state: fake_dev_get_state,
    };

    #[test]
    fn ord6_endpoint_producer_full_lifecycle_registry_and_notifications() {
        let _audio_guard = crate::audio::audio_test_lock();
        let _guard = ORD285_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            register_vtbl_struct(&TEST_SINK_VTBL);
            assert_eq!(Ord6_CreateDeviceProducer(null_mut()), E_POINTER);

            // Odd-aligned output buffer with guard sentinels.
            let mut prod_raw = [0x5Au8; 10];
            let prod_out = prod_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(Ord6_CreateDeviceProducer(prod_out), S_OK);
            assert_eq!((prod_raw[0], prod_raw[9]), (0x5A, 0x5A));
            let producer = prod_out.read_unaligned();
            assert!(!producer.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // QI for IID_IMMDEVICE_PRODUCER and IUnknown; reject unknown IID.
            let mut again: *mut c_void = null_mut();
            let prod_iid = Guid::from_win_guid(IID_IMMDEVICE_PRODUCER);
            assert_eq!(com_call_qi(producer, &prod_iid, &mut again), S_OK);
            assert_eq!(again, producer);
            assert_eq!(com_call_release(again), 1);
            let bogus = Guid::from_win_guid(GUID::new(1, 2, 3, [4, 5, 6, 7, 8, 9, 10, 11]));
            assert_eq!(com_call_qi(producer, &bogus, &mut again), E_NOINTERFACE);

            // slot[10]: writes 0 to odd-aligned output.
            let mut zbuf = [0xFFu8; 6];
            let zptr = zbuf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(com_call_slot(producer, 10, zptr as u64, 0, 0), S_OK);
            assert_eq!(zptr.read_unaligned(), 0);
            assert_eq!((zbuf[0], zbuf[5]), (0xFF, 0xFF));

            // Register notification listener on mask 0x400.
            let mut sink = Box::new(TestSink {
                vtbl: &TEST_SINK_VTBL,
                refs: 1,
                events: Vec::new(),
            });
            let sink_ptr = (&mut *sink as *mut TestSink).cast::<c_void>();
            assert_eq!(
                Ord10_RegisterNotificationClient(NOTIFY_MASK_ENDPOINT, sink_ptr),
                S_OK
            );

            // slot[3]: invalid flow & null out fail cleanly.
            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    producer,
                    3,
                    2,
                    TRUE as u64,
                    std::ptr::addr_of_mut!(dev) as u64
                ),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(producer, 3, 0, TRUE as u64, 0), E_POINTER);

            // Create staged render endpoint (enabled=TRUE).
            assert_eq!(
                com_call_slot(
                    producer,
                    3,
                    0,
                    TRUE as u64,
                    std::ptr::addr_of_mut!(dev) as u64
                ),
                S_OK
            );
            assert!(!dev.is_null());

            // Verify GetId + #7/#9 parity + IMMEndpoint::GetDataFlow.
            let mut id_ptr: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(dev, 5, std::ptr::addr_of_mut!(id_ptr) as u64, 0, 0),
                S_OK
            );
            assert!(!id_ptr.is_null());
            assert_eq!(Ord7_GetEndpointType(id_ptr), 0);
            assert_eq!(Ord9_GetEndpointInstanceId(id_ptr), 0);
            let id_units = guest_wide(id_ptr, MAX_ENDPOINT_ID_CHARS).unwrap();
            let id_str = String::from_utf16_lossy(&id_units);
            assert!(
                id_str.starts_with("{0.0.0.00000000}.{"),
                "unexpected id: {id_str}"
            );
            let reg_subkey_w = PRODUCED_DEVICES.pin(dev).unwrap().reg_subkey_w.clone();
            CoTaskMemFree(id_ptr.cast());

            let mut ep_iface: *mut c_void = null_mut();
            let ep_iid = Guid::from_win_guid(IID_IMMEndpoint);
            assert_eq!(com_call_qi(dev, &ep_iid, &mut ep_iface), S_OK);
            assert_eq!(ep_iface as usize, (dev as usize) + size_of::<usize>());
            let mut flow = 99u32;
            assert_eq!(
                com_call_slot(ep_iface, 3, std::ptr::addr_of_mut!(flow) as u64, 0, 0),
                S_OK
            );
            assert_eq!(flow, 0);
            assert_eq!(com_call_release(ep_iface), 1);

            // Verify PKEY_ENDPOINT_CREATED_TIME written into HKLM\...\Properties.
            let mut store: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    dev,
                    4,
                    STGM_READ as u64,
                    std::ptr::addr_of_mut!(store) as u64,
                    0
                ),
                S_OK
            );
            let mut pv = [0u8; 24];
            let pkey_created = PKEY_ENDPOINT_CREATED_TIME;
            assert_eq!(
                com_call_slot(
                    store,
                    5,
                    std::ptr::addr_of!(pkey_created) as u64,
                    pv.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([pv[0], pv[1]]), VT_BLOB);
            assert_eq!(u32::from_le_bytes([pv[8], pv[9], pv[10], pv[11]]), 16);
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
            assert_eq!(com_call_release(store), 0);

            // While staged, GetState is NOTPRESENT (4) even after SetEndpointState(ACTIVE).
            let mut st = 0u32;
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_NOTPRESENT);
            assert_eq!(com_call_slot(producer, 6, dev as u64, 3, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(producer, 6, dev as u64, DEVICE_STATE_ACTIVE as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_NOTPRESENT);

            // SetDefaultEndpoint rejects inactive (staged) endpoint.
            assert_eq!(com_call_slot(producer, 5, dev as u64, 0, 0), E_INVALIDARG);

            // slot[11]: PublishEndpoint clears staging -> ACTIVE + DeviceAdded notification + active time PKEY.
            sink.events.clear();
            assert_eq!(com_call_slot(producer, 11, dev as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_ACTIVE);
            assert!(sink.events.iter().any(|e| {
                e.0 == NOTIFY_TYPE_STATE_CHANGED && e.1 == DEVICE_STATE_ACTIVE && e.4 == id_str
            }));
            assert!(sink
                .events
                .iter()
                .any(|e| e.0 == NOTIFY_TYPE_DEVICE_ADDED && e.4 == id_str));

            // slot[7] & slot[8]: disable/enable and hide/unhide override effective state.
            assert_eq!(
                com_call_slot(producer, 7, dev as u64, FALSE as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_DISABLED);
            assert_eq!(com_call_slot(producer, 7, dev as u64, TRUE as u64, 0), S_OK);
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_ACTIVE);

            assert_eq!(com_call_slot(producer, 8, dev as u64, TRUE as u64, 0), S_OK);
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_NOTPRESENT);
            assert_eq!(
                com_call_slot(producer, 8, dev as u64, FALSE as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_ACTIVE);

            // slot[5]: SetDefaultEndpoint(eConsole=0) writes Role:0 + Role:1 and notifies both.
            sink.events.clear();
            assert_eq!(com_call_slot(producer, 5, dev as u64, 3, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(producer, 5, dev as u64, 0, 0), S_OK);
            assert_eq!(sink.events.len(), 2);
            assert_eq!(
                (sink.events[0].0, sink.events[0].1, sink.events[0].2),
                (NOTIFY_TYPE_DEFAULT_CHANGED, 0, 0)
            );
            assert_eq!(
                (sink.events[1].0, sink.events[1].1, sink.events[1].2),
                (NOTIFY_TYPE_DEFAULT_CHANGED, 0, 1)
            );

            // Verify Role:0 and Role:1 exist in virtual HKLM.
            let h_dev = reg_open_hklm_w(&reg_subkey_w, KEY_READ).expect("endpoint key");
            let mut ty = 0u32;
            let mut cb = 16u32;
            let mut rb = [0u8; 16];
            let r0 = to_wide_z("Role:0");
            assert_eq!(
                RegQueryValueExW(
                    h_dev,
                    r0.as_ptr(),
                    null_mut(),
                    &mut ty,
                    rb.as_mut_ptr(),
                    &mut cb
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!((ty, cb), (REG_BINARY, 16));
            let _ = RegCloseKey(h_dev);

            // Policy mask disallowing eCommunications (bit 2 = 0) rejects role 2 with E_FAIL.
            let mut rw_store: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    dev,
                    4,
                    STGM_READWRITE as u64,
                    std::ptr::addr_of_mut!(rw_store) as u64,
                    0
                ),
                S_OK
            );
            let mut pv_pol = [0u8; 24];
            pv_pol[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            pv_pol[8..12].copy_from_slice(&0x03u32.to_le_bytes()); // console+multimedia only
            let pkey_pol = PKEY_ENDPOINT_ROLE_POLICY;
            assert_eq!(
                com_call_slot(
                    rw_store,
                    6,
                    std::ptr::addr_of!(pkey_pol) as u64,
                    pv_pol.as_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(com_call_release(rw_store), 0);
            assert_eq!(com_call_slot(producer, 5, dev as u64, 2, 0), E_FAIL);

            // slot[12]: NotifyDefaultEndpointChanged propagates flags.
            sink.events.clear();
            assert_eq!(com_call_slot(producer, 12, dev as u64, 2, 0x77), S_OK);
            assert_eq!(sink.events.len(), 1);
            assert_eq!(
                (
                    sink.events[0].0,
                    sink.events[0].1,
                    sink.events[0].2,
                    sink.events[0].3
                ),
                (NOTIFY_TYPE_DEFAULT_CHANGED, 0, 2, 0x77)
            );

            // slot[4]: RemoveEndpoint deletes HKLM tree and fires DeviceRemoved.
            sink.events.clear();
            assert_eq!(com_call_slot(producer, 4, dev as u64, 0, 0), S_OK);
            assert!(sink
                .events
                .iter()
                .any(|e| e.0 == NOTIFY_TYPE_DEVICE_REMOVED && e.4 == id_str));
            assert!(reg_open_hklm_w(&reg_subkey_w, KEY_READ).is_err());

            // Post-removal mutations and OpenPropertyStore cannot recreate the deleted subtree.
            sink.events.clear();
            assert_eq!(
                com_call_slot(producer, 4, dev as u64, 0, 0),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(
                com_call_slot(producer, 6, dev as u64, DEVICE_STATE_ACTIVE as u64, 0),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            let mut post_store: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    dev,
                    4,
                    STGM_READWRITE as u64,
                    std::ptr::addr_of_mut!(post_store) as u64,
                    0
                ),
                hresult_from_win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(post_store.is_null());
            assert!(reg_open_hklm_w(&reg_subkey_w, KEY_READ).is_err());
            assert!(sink.events.is_empty());

            assert_eq!(Ord11_UnregisterNotificationClient(sink_ptr), S_OK);
            assert_eq!(com_call_release(dev), 0);
            assert_eq!(com_call_release(producer), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn ord6_rejects_copied_tampered_external_cross_owner_and_stale_objects() {
        let _audio_guard = crate::audio::audio_test_lock();
        let _guard = ORD285_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            register_vtbl_struct(&TEST_SINK_VTBL);
            register_vtbl_struct(&FAKE_DEVICE_VTBL);

            let mut prod1: *mut c_void = null_mut();
            let mut prod2: *mut c_void = null_mut();
            assert_eq!(Ord6_CreateDeviceProducer(&mut prod1), S_OK);
            assert_eq!(Ord6_CreateDeviceProducer(&mut prod2), S_OK);

            let mut sink = Box::new(TestSink {
                vtbl: &TEST_SINK_VTBL,
                refs: 1,
                events: Vec::new(),
            });
            let sink_ptr = (&mut *sink as *mut TestSink).cast::<c_void>();
            assert_eq!(
                Ord10_RegisterNotificationClient(NOTIFY_MASK_ENDPOINT, sink_ptr),
                S_OK
            );

            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    prod1,
                    3,
                    0,
                    TRUE as u64,
                    std::ptr::addr_of_mut!(dev) as u64
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(prod1, 6, dev as u64, DEVICE_STATE_ACTIVE as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(prod1, 11, dev as u64, 0, 0), S_OK);
            let reg_subkey_w = PRODUCED_DEVICES.pin(dev).unwrap().reg_subkey_w.clone();

            // Output pointer overlapping a live COM header is rejected without corrupting it.
            assert_eq!(Ord6_CreateDeviceProducer(dev.cast()), E_POINTER);
            assert_eq!(com_call_slot(prod1, 10, dev as u64, 0, 0), E_POINTER);

            // 1. Copied device & endpoint headers are rejected everywhere.
            let mut copied_dev = [
                (dev as *const usize).read_unaligned(),
                (dev as *const usize).add(1).read_unaligned(),
            ];
            let copied_dev_ptr = copied_dev.as_mut_ptr().cast::<c_void>();
            let copied_ep_ptr = copied_dev.as_mut_ptr().add(1).cast::<c_void>();
            let mut st = 0u32;
            let mut flow = 99u32;
            let mut id_out: *mut u16 = 0x55usize as *mut u16;
            assert_eq!(
                com_call_slot(copied_dev_ptr, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    copied_dev_ptr,
                    5,
                    std::ptr::addr_of_mut!(id_out) as u64,
                    0,
                    0
                ),
                E_INVALIDARG
            );
            assert!(id_out.is_null());
            assert_eq!(com_call_add_ref(copied_dev_ptr), 0);
            assert_eq!(com_call_release(copied_dev_ptr), 0);
            assert_eq!(
                com_call_slot(
                    copied_ep_ptr,
                    3,
                    std::ptr::addr_of_mut!(flow) as u64,
                    0,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(com_call_add_ref(copied_ep_ptr), 0);
            assert_eq!(com_call_release(copied_ep_ptr), 0);

            sink.events.clear();
            assert_eq!(
                com_call_slot(prod1, 4, copied_dev_ptr as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 5, copied_dev_ptr as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    prod1,
                    6,
                    copied_dev_ptr as u64,
                    DEVICE_STATE_DISABLED as u64,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 7, copied_dev_ptr as u64, FALSE as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 8, copied_dev_ptr as u64, TRUE as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 11, copied_dev_ptr as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 12, copied_dev_ptr as u64, 0, 0),
                E_INVALIDARG
            );
            assert!(sink.events.is_empty());

            // Passing the secondary IMMEndpoint interface pointer to mutations is also rejected.
            let mut ep_iface: *mut c_void = null_mut();
            let ep_iid = Guid::from_win_guid(IID_IMMEndpoint);
            assert_eq!(com_call_qi(dev, &ep_iid, &mut ep_iface), S_OK);
            assert_eq!(
                com_call_slot(prod1, 4, ep_iface as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 6, ep_iface as u64, DEVICE_STATE_DISABLED as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_release(ep_iface), 1);

            // 2. Tampered live device header (corrupted secondary vtable slot) is rejected.
            let hdr_slot1 = (dev as *mut usize).add(1);
            let orig_slot1 = hdr_slot1.read_unaligned();
            hdr_slot1.write_unaligned(0xDEAD_BEEFusize);
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(prod1, 4, dev as u64, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(prod1, 6, dev as u64, DEVICE_STATE_DISABLED as u64, 0),
                E_INVALIDARG
            );
            let _tamper_key_guard =
                RegKeyGuard(reg_open_hklm_w(&reg_subkey_w, KEY_READ).expect("key intact"));
            hdr_slot1.write_unaligned(orig_slot1);

            // 3. External/forged COM object cannot invoke callbacks or mutate sentinel HKLM key.
            let sentinel_sub =
                format!("{MMDEVICES_BASE}\\Audio\\Render\\{{deadbeef-0000-0000-0000-000000000285}}");
            let sentinel_w = to_wide_z(&sentinel_sub);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, sentinel_w.as_ptr());
            let mut h_sent: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sentinel_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE | KEY_WOW64_64KEY,
                    null_mut(),
                    &mut h_sent,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            reg_set_dword(h_sent, "DeviceState", DEVICE_STATE_ACTIVE).unwrap();
            reg_set_dword(h_sent, "Sentinel", 0x285).unwrap();
            let _ = RegCloseKey(h_sent);

            let fake = Box::new(FakeDevice {
                vtbl: &FAKE_DEVICE_VTBL,
                calls: AtomicU32::new(0),
            });
            let fake_ptr = (&*fake as *const FakeDevice) as *mut c_void;
            sink.events.clear();
            assert_eq!(com_call_slot(prod1, 4, fake_ptr as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(prod1, 5, fake_ptr as u64, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(prod1, 6, fake_ptr as u64, DEVICE_STATE_DISABLED as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 7, fake_ptr as u64, FALSE as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 8, fake_ptr as u64, TRUE as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 11, fake_ptr as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod1, 12, fake_ptr as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(fake.calls.load(Ordering::Acquire), 0);
            assert!(sink.events.is_empty());

            let h_check = reg_open_hklm_w(&sentinel_w, KEY_READ).expect("sentinel untouched");
            assert_eq!(
                reg_query_dword(h_check, "DeviceState"),
                Some(DEVICE_STATE_ACTIVE)
            );
            assert_eq!(reg_query_dword(h_check, "Sentinel"), Some(0x285));
            assert!(reg_query_raw(h_check, "Role:0").unwrap().is_none());
            let _ = RegCloseKey(h_check);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, sentinel_w.as_ptr());

            // 4. Cross-producer ownership check: prod2 cannot mutate prod1's device.
            assert_eq!(com_call_slot(prod2, 4, dev as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(prod2, 5, dev as u64, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(prod2, 6, dev as u64, DEVICE_STATE_DISABLED as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod2, 7, dev as u64, FALSE as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(prod2, 8, dev as u64, TRUE as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(prod2, 11, dev as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(prod2, 12, dev as u64, 0, 0), E_INVALIDARG);

            // 5. Stale (released) producer is rejected across all methods.
            let stale_vtbl = (prod2 as *const *const usize).read_unaligned();
            assert_eq!(com_call_release(prod2), 0);
            let call_stale = |slot: usize, a1: u64, a2: u64, a3: u64| -> HRESULT {
                let target = stale_vtbl.add(slot).read_unaligned();
                crate::call_guest8(target, prod2 as u64, a1, a2, a3, 0, 0, 0, 0) as HRESULT
            };
            let mut qi_out: *mut c_void = 0x77usize as *mut c_void;
            let unk_iid = IID_IUnknown;
            assert_eq!(
                call_stale(
                    0,
                    std::ptr::addr_of!(unk_iid) as u64,
                    std::ptr::addr_of_mut!(qi_out) as u64,
                    0
                ),
                E_INVALIDARG
            );
            assert!(qi_out.is_null());
            assert_eq!(call_stale(1, 0, 0, 0), 0);
            assert_eq!(call_stale(2, 0, 0, 0), 0);
            let mut tmp_dev: *mut c_void = 0x88usize as *mut c_void;
            assert_eq!(
                call_stale(3, 0, TRUE as u64, std::ptr::addr_of_mut!(tmp_dev) as u64),
                E_INVALIDARG
            );
            assert!(tmp_dev.is_null());
            assert_eq!(call_stale(4, dev as u64, 0, 0), E_INVALIDARG);
            let mut zout = 1u32;
            assert_eq!(
                call_stale(10, std::ptr::addr_of_mut!(zout) as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(zout, 1);

            // Real device is still active and cleanly removable by its owner prod1.
            assert_eq!(
                com_call_slot(dev, 6, std::ptr::addr_of_mut!(st) as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, DEVICE_STATE_ACTIVE);
            assert_eq!(com_call_slot(prod1, 4, dev as u64, 0, 0), S_OK);
            assert_eq!(Ord11_UnregisterNotificationClient(sink_ptr), S_OK);
            assert_eq!(com_call_release(dev), 0);
            assert_eq!(com_call_release(prod1), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn ord6_compute_endpoint_rank_uses_heuristics_and_exceptions() {
        let _audio_guard = crate::audio::audio_test_lock();
        let _guard = ORD285_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut producer: *mut c_void = null_mut();
            assert_eq!(Ord6_CreateDeviceProducer(&mut producer), S_OK);

            // Build an isolated root key in virtual HKLM so we never pollute default heuristics.
            let root_sub = "SOFTWARE\\PortFactoryTest\\MMDevOrd285Heuristics";
            let root_w = to_wide_z(root_sub);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, root_w.as_ptr());
            let mut h_root: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    root_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut h_root,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );

            // Factors: only Factor_1 (FormFactor=Headphones=3) and Factor_2 (BusType=USB=3) active.
            let mut factors = [0u8; 7 * 20];
            for i in 0..7 {
                factors[i * 20..i * 20 + 4].copy_from_slice(&8u32.to_le_bytes()); // skipped
            }
            // Factor_1 = Headphones (3)
            factors[20..24].copy_from_slice(&0u32.to_le_bytes());
            factors[24..28].copy_from_slice(&3u32.to_le_bytes());
            // Factor_2 = USB (3)
            factors[40..44].copy_from_slice(&0u32.to_le_bytes());
            factors[44..48].copy_from_slice(&3u32.to_le_bytes());

            // Reject invalid role/flow and out-ptr overlapping producer header.
            let mut rank = 0u32;
            let fn_rank = validated_com_method(producer, 9).unwrap();
            assert_eq!(
                crate::call_guest8(
                    fn_rank,
                    producer as u64,
                    h_root as u64,
                    3,
                    0,
                    factors.as_ptr() as u64,
                    std::ptr::addr_of_mut!(rank) as u64,
                    0,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                crate::call_guest8(
                    fn_rank,
                    producer as u64,
                    h_root as u64,
                    0,
                    2,
                    factors.as_ptr() as u64,
                    std::ptr::addr_of_mut!(rank) as u64,
                    0,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                crate::call_guest8(
                    fn_rank,
                    producer as u64,
                    h_root as u64,
                    0,
                    0,
                    factors.as_ptr() as u64,
                    producer as u64,
                    0,
                    0,
                ) as HRESULT,
                E_POINTER
            );

            // Without registry entries -> base 0x6000_0000.
            let hr = crate::call_guest8(
                fn_rank,
                producer as u64,
                h_root as u64,
                0, // eConsole
                0, // eRender
                factors.as_ptr() as u64,
                std::ptr::addr_of_mut!(rank) as u64,
                0,
                0,
            ) as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(rank, 0x6000_0000);

            // Populate Default\Role_0\Factor_1 (WeightFactor=100, Render\Headphones=50)
            // and Factor_2 (WeightFactor=10, USB=7) -> 0x6000_0000 + 5070.
            let f1_w = to_wide_z("DefaultDeviceHeuristics\\Default\\Role_0\\Factor_1\\Render");
            let mut h_f1_render: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    h_root,
                    f1_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut h_f1_render,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            reg_set_dword(h_f1_render, "Headphones", 50).unwrap();
            let _ = RegCloseKey(h_f1_render);

            let f1_parent_w = to_wide_z("DefaultDeviceHeuristics\\Default\\Role_0\\Factor_1");
            let mut h_f1: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(h_root, f1_parent_w.as_ptr(), 0, KEY_WRITE, &mut h_f1),
                err::ERROR_SUCCESS
            );
            reg_set_dword(h_f1, "WeightFactor", 100).unwrap();
            let _ = RegCloseKey(h_f1);

            let f2_w = to_wide_z("DefaultDeviceHeuristics\\Default\\Role_0\\Factor_2");
            let mut h_f2: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    h_root,
                    f2_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut h_f2,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            reg_set_dword(h_f2, "WeightFactor", 10).unwrap();
            reg_set_dword(h_f2, "USB", 7).unwrap();
            let _ = RegCloseKey(h_f2);

            let hr2 = crate::call_guest8(
                fn_rank,
                producer as u64,
                h_root as u64,
                0,
                0,
                factors.as_ptr() as u64,
                std::ptr::addr_of_mut!(rank) as u64,
                0,
                0,
            ) as HRESULT;
            assert_eq!(hr2, S_OK);
            assert_eq!(rank, 0x6000_0000 + 5070);

            // Add an Exception rule (type 2 = hard promote -> 0xD000_0000) matching FormFactor=Headphones.
            let exc_w = to_wide_z("DefaultDeviceHeuristics\\OEM\\Role_0\\Exceptions\\10");
            let mut h_exc: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    h_root,
                    exc_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut h_exc,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            reg_set_dword(h_exc, "RankValue", 1).unwrap();
            reg_set_dword(h_exc, "ExceptionType", 2).unwrap();
            let ef1_w = to_wide_z("Factor_1");
            let mut h_ef1: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    h_exc,
                    ef1_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut h_ef1,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            reg_set_dword(h_ef1, "FormFactor", 1u32 << 3).unwrap();
            let _ = RegCloseKey(h_ef1);
            let _ = RegCloseKey(h_exc);

            let hr3 = crate::call_guest8(
                fn_rank,
                producer as u64,
                h_root as u64,
                0,
                0,
                factors.as_ptr() as u64,
                std::ptr::addr_of_mut!(rank) as u64,
                0,
                0,
            ) as HRESULT;
            assert_eq!(hr3, S_OK);
            assert_eq!(rank, 0xD000_0000);

            let _ = RegCloseKey(h_root);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, root_w.as_ptr());
            assert_eq!(com_call_release(producer), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
