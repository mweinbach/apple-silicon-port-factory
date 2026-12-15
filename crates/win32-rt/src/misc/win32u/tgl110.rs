//! DirectComposition telemetry syscalls backed by guest-local ETW providers,
//! activity correlation, and active-listener gating.
//!
//! # Primary ABI & schema evidence (static read-only retail PE + matching PDB)
//! - Windows 10 17763 `win32kbase.sys` (`sha256:0c1e5e494af0606c...`, PDB
//!   `D75775E475D914E54A6E50AE789310881`):
//!   - `NtDCompositionTelemetryAnimationScenarioBegin` (RVA `0x3c360`,
//!     `CTelemetryInfo::AnimationScenarioBegin` `0x93588`):
//!     `(ULONG channel, SIZE_T size, const void *info) -> NTSTATUS`.
//!     Rejects `info == NULL`, `size < 0x30`, `size > 0xf0`, or odd `size` with
//!     `STATUS_INVALID_PARAMETER`; probes `info` with 8-byte alignment
//!     (`STATUS_DATATYPE_MISALIGNMENT` on misalignment, `STATUS_ACCESS_VIOLATION`
//!     on bad address/page); looks up channel via `ReferenceHandleAndLock`
//!     (`0x3b6e0`/`0x3b7c4` -> `STATUS_ACCESS_DENIED`).
//!   - `NtDCompositionTelemetryAnimationScenarioReference` (RVA `0x3d270`,
//!     `CTelemetryInfo::AnimationScenarioReference` `0x96f34`):
//!     `(ULONG channel, const GUID *scenario_guid, const UINT64 *unique_key) -> NTSTATUS`.
//!     Rejects null pointers with `STATUS_INVALID_PARAMETER`, reads unaligned
//!     `unique_key` (8 B) and `scenario_guid` (16 B) (`STATUS_ACCESS_VIOLATION`),
//!     then locks channel (`STATUS_ACCESS_DENIED`).
//!   - `NtDCompositionTelemetryAnimationScenarioUnreference` (RVA `0x3d370`,
//!     `CTelemetryInfo::AnimationScenarioUnreference` `0x96ff4`):
//!     same ABI and probe order as `Reference`.
//!   - `NtDCompositionTelemetryTouchInteractionBegin` (RVA `0x3d70`,
//!     `CTelemetryInfo::AddInteractionBeginInfo` `0x3aa8`):
//!     `(ULONG channel, SIZE_T size, const void *info) -> NTSTATUS`.
//!     Rejects `info == NULL`, `size == 0`, or `size > 0xc8` with
//!     `STATUS_INVALID_PARAMETER`; probes `info` with 8-byte alignment
//!     (`STATUS_DATATYPE_MISALIGNMENT` / `STATUS_ACCESS_VIOLATION`); locks
//!     channel (`STATUS_ACCESS_DENIED`).
//!   - `NtDCompositionTelemetryTouchInteractionUpdate` (RVA `0x2b10`):
//!     `(ULONG channel, SIZE_T size, const void *info) -> NTSTATUS`.
//!     Rejects `info == NULL` or `size != 0x40` with `STATUS_INVALID_PARAMETER`,
//!     copies unaligned 64-byte `TOUCH_TELEMETRY_UPDATE_INFO`
//!     (`STATUS_ACCESS_VIOLATION`), then locks channel (`STATUS_ACCESS_DENIED`).
//!   - `NtDCompositionTelemetryTouchInteractionEnd` (RVA `0x4070`):
//!     `(ULONG channel, const UINT64 *unique_key) -> NTSTATUS`.
//!     Rejects `unique_key == NULL` with `STATUS_INVALID_PARAMETER`, reads
//!     unaligned 8-byte `unique_key` (`STATUS_ACCESS_VIOLATION`), then locks
//!     channel (`STATUS_ACCESS_DENIED`).
//! - Windows 11 26100.863 `win32kbase.sys` (`sha256:b5bdd12c6a07f634...`, PDB
//!   `6D76500C9E5AA59812CC93815DB95EA21`):
//!   - `NtDCompositionTelemetrySetApplicationId` (RVA `0x5e3e0`,
//!     `CApplicationChannel::TelemetrySetApplicationId` `0x5e274`):
//!     `(ULONG channel, SIZE_T size, const WCHAR *app_id) -> NTSTATUS`.
//!     Rejects `app_id == NULL`, `size == 0`, odd `size`, or `size > 0x12c` with
//!     `STATUS_INVALID_PARAMETER`; copies unaligned `size` bytes into a zeroed
//!     `0x12e`-byte buffer (`STATUS_ACCESS_VIOLATION`), then locks channel
//!     (`STATUS_ACCESS_DENIED`).
//! - Windows 10 17763 `dcomp.dll` (`sha256:0ae9af544fdc5ba6...`, PDB
//!   `127D433736066D1C21F2B1B09140E23E1`):
//!   - `Microsoft-Windows-DirectComposition` (`{c44219d0-f344-11df-a5e2-b307dfd72085}`,
//!     RVA `0x16a858`): `DCOMPEVENT_ANIMATION_SCENARIO_BEGIN` (id 50, `0x172238`),
//!     `DCOMPEVENT_ANIMATION_SCENARIO_REFERENCE` (id 51, `0x1717b0`),
//!     `DCOMPEVENT_ANIMATION_SCENARIO_UNREFERENCE` (id 52, `0x1716c8`).
//!   - Packed layouts verified from `CDevice::TelemetryAnimationScenarioBegin`
//!     (`0x45870`) and `CDevice::TelemetryTouchInteractionBegin` (`0xbe50`).
//! - Windows 10 17763.1131 `dwmcore.dll` (`sha256:478899068dfdcfbc...`, PDB
//!   `2BAAFF3509419590A7EF1583630080411`, `CRIM` WEVT_TEMPLATE at file `0x322710`):
//!   - `DCOMPOSITION_TELEMETRY_ANIMATION_SCENARIO_PACKED_INFO::VerifyInfo` (`0xaea54`)
//!     and `TOUCH_TELEMETRY_BEGIN_PACKED_INFO::VerifyInfo` (`0x1eda8`).
//!   - `Microsoft-Windows-Dwm-Core` (`{9e9bba3c-2e38-40cb-99f4-9e8281425164}`,
//!     RVA `0x273fb8`): event descriptors 173, 174, 175, 178, 237, 238, 239, 259,
//!     330, 332, 357 and `McTemplate*` payload layouts.
//! Only publish touch API records for an observed channel submission and
//! a confirmed local compositor frame. No DWM scenario or aggregation data.

use super::composition;
use crate::advapi32;
use crate::dxgi::adapter;
use crate::kernel32::{memory, time};
use crate::misc::dcomp::frames;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use crate::types::NTSTATUS;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex};

const STATUS_NO_MEMORY: NTSTATUS = 0xc0000017u32 as i32;
const STATUS_DATATYPE_MISALIGNMENT: NTSTATUS = 0x8000_0002u32 as i32;

const ANIMATION_PACKED_MIN_BYTES: usize = 0x30;
const ANIMATION_PACKED_MAX_BYTES: usize = 0xf0;
const ANIMATION_PACKED_VERSION: u16 = 0x1000;
const APP_ID_MAX_BYTES: usize = 0x12c;
const TOUCH_BEGIN_MAX_BYTES: usize = 0xc8;
const TOUCH_BEGIN_HEADER_BYTES: usize = 0x20;
const TOUCH_UPDATE_INFO_BYTES: usize = 0x40;

const EVENT_ACTIVITY_CTRL_GET_ID: u32 = 1;
const EVENT_ACTIVITY_CTRL_CREATE_ID: u32 = 3;
const EVENT_DATA_DESCRIPTOR_TYPE_NONE: u8 = 0;

const GUID_ZERO: [u8; 16] = [0u8; 16];

// Verified retail ETW provider GUIDs (little-endian Windows GUID layout).
/// `Microsoft-Windows-Dwm-Core` `{9e9bba3c-2e38-40cb-99f4-9e8281425164}` (`dwmcore.dll` `0x273fb8`).
const DWM_CORE_PROVIDER_GUID: [u8; 16] = [
    0x3c, 0xba, 0x9b, 0x9e, 0x38, 0x2e, 0xcb, 0x40, 0x99, 0xf4, 0x9e, 0x82, 0x81, 0x42, 0x51, 0x64,
];
/// `Microsoft-Windows-DirectComposition` `{c44219d0-f344-11df-a5e2-b307dfd72085}` (`dcomp.dll` `0x16a858`).
const DCOMP_PROVIDER_GUID: [u8; 16] = [
    0xd0, 0x19, 0x42, 0xc4, 0x44, 0xf3, 0xdf, 0x11, 0xa5, 0xe2, 0xb3, 0x07, 0xdf, 0xd7, 0x20, 0x85,
];
const fn event_descriptor(
    id: u16,
    version: u8,
    channel: u8,
    level: u8,
    opcode: u8,
    task: u16,
    keyword: u64,
) -> [u8; 16] {
    let id_b = id.to_le_bytes();
    let task_b = task.to_le_bytes();
    let kw_b = keyword.to_le_bytes();
    [
        id_b[0], id_b[1], version, channel, level, opcode, task_b[0], task_b[1], kw_b[0], kw_b[1],
        kw_b[2], kw_b[3], kw_b[4], kw_b[5], kw_b[6], kw_b[7],
    ]
}

// Verified `Microsoft-Windows-DirectComposition` descriptors (`dcomp.dll` CRIM / PDB).
const DESC_DCOMP_ANIMATION_BEGIN: [u8; 16] =
    event_descriptor(50, 0, 16, 5, 0, 37, 0x8000_0000_0000_0022);
const DESC_DCOMP_ANIMATION_REF: [u8; 16] =
    event_descriptor(51, 0, 16, 5, 0, 38, 0x8000_0000_0000_0022);
const DESC_DCOMP_ANIMATION_UNREF: [u8; 16] =
    event_descriptor(52, 0, 16, 5, 0, 39, 0x8000_0000_0000_0022);

// Verified `Microsoft-Windows-Dwm-Core` descriptors (`dwmcore.dll` CRIM / PDB).
const DESC_DWM_TOUCH_BEGIN_API: [u8; 16] =
    event_descriptor(173, 1, 16, 5, 0, 173, 0x8000_0000_0022_0001);
const DESC_DWM_TOUCH_UPDATE_API: [u8; 16] =
    event_descriptor(174, 1, 16, 5, 0, 113, 0x8000_0000_0020_0001);
const DESC_DWM_TOUCH_END_API: [u8; 16] =
    event_descriptor(178, 1, 16, 5, 0, 113, 0x8000_0000_0020_0001);
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct EventDataDescriptor {
    ptr: u64,
    size: u32,
    data_type: u8,
    reserved1: u8,
    reserved2: u16,
}
const _: () = assert!(std::mem::size_of::<EventDataDescriptor>() == 16);

impl EventDataDescriptor {
    fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr() as u64,
            size: bytes.len() as u32,
            data_type: EVENT_DATA_DESCRIPTOR_TYPE_NONE,
            reserved1: 0,
            reserved2: 0,
        }
    }

}

struct RegisteredProviders {
    dwm_core: u64,
    dcomp: u64,
}

static PROVIDERS: LazyLock<RegisteredProviders> = LazyLock::new(|| unsafe {
    let mut dwm_core = 0u64;
    let _ = advapi32::EventRegister(
        DWM_CORE_PROVIDER_GUID.as_ptr(),
        null(),
        null_mut(),
        &mut dwm_core,
    );

    let mut dcomp = 0u64;
    let _ = advapi32::EventRegister(DCOMP_PROVIDER_GUID.as_ptr(), null(), null_mut(), &mut dcomp);

    RegisteredProviders { dwm_core, dcomp }
});

#[derive(Clone)]
struct ParsedAnimationScenario {
    version: u16,
    scenario_priority: u16,
    flags: u16,
    qpc_initiate: u64,
    qpc_input: u64,
    ms_intended_duration: u32,
    scenario_guid: [u8; 16],
    scenario_name: Vec<u16>,
    scenario_details: Vec<u16>,
}

#[derive(Clone)]
struct AnimationScenarioState {
    activity_id: [u8; 16],
    related_activity_id: [u8; 16],
    ref_keys: HashMap<u64, u32>,
    total_refs: u32,
}

#[derive(Clone)]
struct ParsedTouchBegin {
    unique_key: u64,
    surface_width: u16,
    surface_height: u16,
    app_user_model_id: Vec<u16>,
}

#[derive(Clone, Copy)]
struct ParsedTouchUpdate {
    unique_key: u64,
    qpc_kernel_input_start: u64,
    qpc_interaction_lib_start: u64,
    qpc_interaction_lib_stop: u64,
    input_type: u32,
    touch_points: u16,
    manipulation_frame: u32,
    pointer_frame: u32,
    in_parallel_mode: u16,
}

#[derive(Clone)]
struct TouchScenarioState {
    begin: ParsedTouchBegin,
    // Coalesce updates until End. The next batch must have been submitted
    // after this update before it can be associated with a compositor frame.
    last_update: Option<(ParsedTouchUpdate, u32, u64)>,
    activity_id: [u8; 16],
    related_activity_id: [u8; 16],
}

#[derive(Default)]
struct ChannelTelemetry {
    app_id: Vec<u16>,
    animations: HashMap<[u8; 16], AnimationScenarioState>,
    touches: HashMap<u64, TouchScenarioState>,
}

#[derive(Default)]
struct TelemetryStore {
    channels: HashMap<u32, ChannelTelemetry>,
}

static STORE: LazyLock<Mutex<TelemetryStore>> = LazyLock::new(Default::default);

fn rd_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn rd_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

fn nul_terminated_wstr_bytes(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity((units.len() + 1) * 2);
    for &u in units {
        if u == 0 {
            break;
        }
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn qpc_now() -> u64 {
    let mut now = 0i64;
    unsafe {
        let _ = time::QueryPerformanceCounter(&mut now);
    }
    now.max(0) as u64
}

fn current_thread_activity_id() -> [u8; 16] {
    let mut id = GUID_ZERO;
    unsafe {
        let _ = advapi32::EventActivityIdControl(EVENT_ACTIVITY_CTRL_GET_ID, id.as_mut_ptr());
    }
    id
}

fn create_activity_id() -> [u8; 16] {
    let mut id = GUID_ZERO;
    unsafe {
        let _ = advapi32::EventActivityIdControl(EVENT_ACTIVITY_CTRL_CREATE_ID, id.as_mut_ptr());
    }
    id
}

fn related_ptr(related: &[u8; 16]) -> *const u8 {
    if *related == GUID_ZERO {
        null()
    } else {
        related.as_ptr()
    }
}

unsafe fn read_guest_exact(src: *const u8, dst: &mut [u8]) -> Result<(), NTSTATUS> {
    if !memory::guest_io_accessible(src as usize, dst.len(), false)
        || memory::read_guest_io_bytes(src, dst).is_err()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

/// Mirrors `DCOMPOSITION_TELEMETRY_ANIMATION_SCENARIO_PACKED_INFO::VerifyInfo`
/// (`dwmcore.dll` 17763.1131 RVA `0xaea54`).
fn parse_animation_scenario_packed(buf: &[u8]) -> Option<ParsedAnimationScenario> {
    if buf.len() < ANIMATION_PACKED_MIN_BYTES {
        return None;
    }
    let version = rd_u16(buf, 0x00);
    if version != ANIMATION_PACKED_VERSION {
        return None;
    }
    let packed_size = rd_u16(buf, 0x02) as usize;
    if packed_size < ANIMATION_PACKED_MIN_BYTES || packed_size > buf.len() {
        return None;
    }

    let guid_off = rd_u16(buf, 0x20) as usize;
    let mut scenario_guid = GUID_ZERO;
    if guid_off != 0 {
        if (guid_off & 3) != 0 || guid_off.checked_add(16)? > packed_size {
            return None;
        }
        scenario_guid.copy_from_slice(&buf[guid_off..guid_off + 16]);
    }

    let name_off = rd_u16(buf, 0x22) as usize;
    let name_len = rd_u16(buf, 0x24) as usize;
    let mut scenario_name = Vec::new();
    if name_off != 0 {
        if (name_off & 1) != 0 {
            return None;
        }
        let byte_len = name_len.checked_add(1)?.checked_mul(2)?;
        if name_off.checked_add(byte_len)? > packed_size {
            return None;
        }
        if rd_u16(buf, name_off + name_len * 2) != 0 {
            return None;
        }
        scenario_name.reserve(name_len);
        for i in 0..name_len {
            scenario_name.push(rd_u16(buf, name_off + i * 2));
        }
    }

    let details_off = rd_u16(buf, 0x26) as usize;
    let details_len = rd_u16(buf, 0x28) as usize;
    let mut scenario_details = Vec::new();
    if details_off != 0 {
        if (details_off & 1) != 0 {
            return None;
        }
        let byte_len = details_len.checked_add(1)?.checked_mul(2)?;
        if details_off.checked_add(byte_len)? > packed_size {
            return None;
        }
        if rd_u16(buf, details_off + details_len * 2) != 0 {
            return None;
        }
        scenario_details.reserve(details_len);
        for i in 0..details_len {
            scenario_details.push(rd_u16(buf, details_off + i * 2));
        }
    }

    Some(ParsedAnimationScenario {
        version,
        scenario_priority: rd_u16(buf, 0x04),
        flags: rd_u16(buf, 0x06),
        qpc_initiate: rd_u64(buf, 0x08),
        qpc_input: rd_u64(buf, 0x10),
        ms_intended_duration: rd_u32(buf, 0x18),
        scenario_guid,
        scenario_name,
        scenario_details,
    })
}

/// Mirrors `TOUCH_TELEMETRY_BEGIN_PACKED_INFO::VerifyInfo`
/// (`dwmcore.dll` 17763.1131 RVA `0x1eda8`).
fn parse_touch_begin_packed(buf: &[u8]) -> Option<ParsedTouchBegin> {
    if buf.len() < TOUCH_BEGIN_HEADER_BYTES {
        return None;
    }
    let packed_size = rd_u16(buf, 0x08) as usize;
    if packed_size < TOUCH_BEGIN_HEADER_BYTES || packed_size > buf.len() {
        return None;
    }
    let app_id_off = rd_u16(buf, 0x18) as usize;
    let app_id_len = rd_u16(buf, 0x1a) as usize;
    let mut app_user_model_id = Vec::new();
    if app_id_off != 0 {
        if (app_id_off & 1) != 0 {
            return None;
        }
        let byte_len = app_id_len.checked_add(1)?.checked_mul(2)?;
        if app_id_off.checked_add(byte_len)? > packed_size {
            return None;
        }
        if rd_u16(buf, app_id_off + app_id_len * 2) != 0 {
            return None;
        }
        app_user_model_id.reserve(app_id_len);
        for i in 0..app_id_len {
            app_user_model_id.push(rd_u16(buf, app_id_off + i * 2));
        }
    }

    Some(ParsedTouchBegin {
        unique_key: rd_u64(buf, 0x00),
        surface_width: rd_u16(buf, 0x0a),
        surface_height: rd_u16(buf, 0x0c),
        app_user_model_id,
    })
}

fn parse_touch_update(buf: &[u8; TOUCH_UPDATE_INFO_BYTES]) -> ParsedTouchUpdate {
    ParsedTouchUpdate {
        unique_key: rd_u64(buf, 0x00),
        qpc_kernel_input_start: rd_u64(buf, 0x08),
        qpc_interaction_lib_start: rd_u64(buf, 0x10),
        qpc_interaction_lib_stop: rd_u64(buf, 0x18),
        input_type: rd_u32(buf, 0x20),
        touch_points: rd_u16(buf, 0x24),
        manipulation_frame: rd_u32(buf, 0x28),
        pointer_frame: rd_u32(buf, 0x2c),
        in_parallel_mode: rd_u16(buf, 0x34),
    }
}

fn prune_stale_channels(keep_channel: u32) {
    let ids: Vec<u32> = {
        let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        store
            .channels
            .keys()
            .copied()
            .filter(|&cid| cid != keep_channel)
            .collect()
    };
    let dead: Vec<u32> = ids
        .into_iter()
        .filter(|&cid| composition::channel_batch_id(cid).is_none())
        .collect();
    if !dead.is_empty() {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        for cid in dead {
            store.channels.remove(&cid);
        }
    }
}

/// Drop outstanding activities when the owning channel closes.
pub(super) fn retire_channel(channel: u32) {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    store.channels.remove(&channel);
}

unsafe fn write_etw_if_enabled(
    handle: u64,
    desc: &[u8; 16],
    activity: &[u8; 16],
    related: &[u8; 16],
    items: &[EventDataDescriptor],
) {
    if handle == 0 || advapi32::EventEnabled(handle, desc.as_ptr().cast()) == 0 {
        return;
    }
    let _ = advapi32::EventWriteTransfer(
        handle,
        desc.as_ptr().cast(),
        activity.as_ptr(),
        related_ptr(related),
        items.len() as u32,
        items.as_ptr().cast(),
    );
}

unsafe fn emit_dcomp_animation_begin(
    channel: u32,
    parsed: &ParsedAnimationScenario,
    activity: &[u8; 16],
    related: &[u8; 16],
) {
    let p = &*PROVIDERS;
    if p.dcomp == 0
        || advapi32::EventEnabled(p.dcomp, DESC_DCOMP_ANIMATION_BEGIN.as_ptr().cast()) == 0
    {
        return;
    }
    let device_id = (channel as u64).to_le_bytes();
    let ch = channel.to_le_bytes();
    let version = parsed.version.to_le_bytes();
    let priority = parsed.scenario_priority.to_le_bytes();
    let flags = parsed.flags.to_le_bytes();
    let qpc_init = parsed.qpc_initiate.to_le_bytes();
    let qpc_inp = parsed.qpc_input.to_le_bytes();
    let dur = parsed.ms_intended_duration.to_le_bytes();
    let name_w = nul_terminated_wstr_bytes(&parsed.scenario_name);
    let details_w = nul_terminated_wstr_bytes(&parsed.scenario_details);
    let items = [
        EventDataDescriptor::from_bytes(&device_id),
        EventDataDescriptor::from_bytes(&ch),
        EventDataDescriptor::from_bytes(&version),
        EventDataDescriptor::from_bytes(&priority),
        EventDataDescriptor::from_bytes(&flags),
        EventDataDescriptor::from_bytes(&qpc_init),
        EventDataDescriptor::from_bytes(&qpc_inp),
        EventDataDescriptor::from_bytes(&dur),
        EventDataDescriptor::from_bytes(&parsed.scenario_guid),
        EventDataDescriptor::from_bytes(&name_w),
        EventDataDescriptor::from_bytes(&details_w),
    ];
    write_etw_if_enabled(
        p.dcomp,
        &DESC_DCOMP_ANIMATION_BEGIN,
        activity,
        related,
        &items,
    );
}

unsafe fn emit_dcomp_animation_ref_or_unref(
    desc: &[u8; 16],
    channel: u32,
    scenario_guid: &[u8; 16],
    unique_key: u64,
    activity: &[u8; 16],
    related: &[u8; 16],
) {
    let p = &*PROVIDERS;
    if p.dcomp == 0 || advapi32::EventEnabled(p.dcomp, desc.as_ptr().cast()) == 0 {
        return;
    }
    let device_id = (channel as u64).to_le_bytes();
    let ch = channel.to_le_bytes();
    let key = unique_key.to_le_bytes();
    let items = [
        EventDataDescriptor::from_bytes(&device_id),
        EventDataDescriptor::from_bytes(&ch),
        EventDataDescriptor::from_bytes(scenario_guid),
        EventDataDescriptor::from_bytes(&key),
    ];
    write_etw_if_enabled(p.dcomp, desc, activity, related, &items);
}

unsafe fn emit_confirmed_touch(channel: u32, state: TouchScenarioState) {
    let Some((upd, batch, update_qpc)) = state.last_update else { return };
    let Some(frame) = composition::confirmed_batch_frame(channel, batch) else { return };
    let Some((stats, _)) = frames::query_statistics(frame) else { return };
    // A compositor frame already in progress at update time cannot measure it.
    if stats.start_time < update_qpc || stats.start_time == 0 { return; }
    let p = &*PROVIDERS;
    if p.dwm_core == 0 { return; }
    let activity = &state.activity_id;
    let related = &state.related_activity_id;
    let key_b = state.begin.unique_key.to_le_bytes();
    let w_b = state.begin.surface_width.to_le_bytes();
    let h_b = state.begin.surface_height.to_le_bytes();
    let frame_b = frame.to_le_bytes();
    let mon_cnt = crate::user32::misc::GetSystemMetrics(80).to_le_bytes();
    let luid_b = adapter::adapter_luid().to_le_bytes();
    // This runtime exposes a Metal adapter, never the Windows WARP rasterizer.
    let is_warp = 0u32.to_le_bytes();
    let in_parallel = u32::from(upd.in_parallel_mode != 0).to_le_bytes();
    let app_w = nul_terminated_wstr_bytes(&state.begin.app_user_model_id);

    if advapi32::EventEnabled(p.dwm_core, DESC_DWM_TOUCH_BEGIN_API.as_ptr().cast()) != 0 {
        let items = [
            EventDataDescriptor::from_bytes(&key_b),
            EventDataDescriptor::from_bytes(&w_b),
            EventDataDescriptor::from_bytes(&h_b),
            EventDataDescriptor::from_bytes(&frame_b),
            EventDataDescriptor::from_bytes(&mon_cnt),
            EventDataDescriptor::from_bytes(&luid_b),
            EventDataDescriptor::from_bytes(&is_warp),
            EventDataDescriptor::from_bytes(&in_parallel),
            EventDataDescriptor::from_bytes(&app_w),
        ];
        write_etw_if_enabled(
            p.dwm_core,
            &DESC_DWM_TOUCH_BEGIN_API,
            &state.activity_id,
            &state.related_activity_id,
            &items,
        );
    }

    if advapi32::EventEnabled(p.dwm_core, DESC_DWM_TOUCH_UPDATE_API.as_ptr().cast()) != 0 {
        let key_b = upd.unique_key.to_le_bytes();
        let k_start = upd.qpc_kernel_input_start.to_le_bytes();
        let l_start = upd.qpc_interaction_lib_start.to_le_bytes();
        let l_stop = upd.qpc_interaction_lib_stop.to_le_bytes();
        let r_start = stats.start_time.to_le_bytes();
        let input_type = upd.input_type.to_le_bytes();
        let touch_pts = upd.touch_points.to_le_bytes();
        let m_frame = upd.manipulation_frame.to_le_bytes();
        let p_frame = upd.pointer_frame.to_le_bytes();
        let frame_b = frame.to_le_bytes();
        let in_par = (u32::from(upd.in_parallel_mode != 0)).to_le_bytes();
        let items = [
            EventDataDescriptor::from_bytes(&key_b),
            EventDataDescriptor::from_bytes(&k_start),
            EventDataDescriptor::from_bytes(&l_start),
            EventDataDescriptor::from_bytes(&l_stop),
            EventDataDescriptor::from_bytes(&r_start),
            EventDataDescriptor::from_bytes(&input_type),
            EventDataDescriptor::from_bytes(&touch_pts),
            EventDataDescriptor::from_bytes(&m_frame),
            EventDataDescriptor::from_bytes(&p_frame),
            EventDataDescriptor::from_bytes(&frame_b),
            EventDataDescriptor::from_bytes(&mon_cnt),
            EventDataDescriptor::from_bytes(&luid_b),
            EventDataDescriptor::from_bytes(&is_warp),
            EventDataDescriptor::from_bytes(&in_par),
        ];
        write_etw_if_enabled(
            p.dwm_core,
            &DESC_DWM_TOUCH_UPDATE_API,
            activity,
            related,
            &items,
        );
    }

    write_etw_if_enabled(
        p.dwm_core, &DESC_DWM_TOUCH_END_API, activity, related,
        &[EventDataDescriptor::from_bytes(&key_b), EventDataDescriptor::from_bytes(&frame_b)],
    );
}

pub unsafe extern "win64" fn NtDCompositionTelemetryAnimationScenarioBegin(
    channel: u32,
    size: usize,
    info: *const c_void,
) -> NTSTATUS {
    if info.is_null()
        || size < ANIMATION_PACKED_MIN_BYTES
        || size > ANIMATION_PACKED_MAX_BYTES
        || (size & 1) != 0
    {
        return STATUS_INVALID_PARAMETER;
    }
    let addr = info as usize;
    if (addr & 7) != 0 {
        return STATUS_DATATYPE_MISALIGNMENT;
    }
    if addr
        .checked_add(size)
        .is_none_or(|end| end > isize::MAX as usize)
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }
    let mut raw = [0u8; ANIMATION_PACKED_MAX_BYTES];
    if let Err(status) = read_guest_exact(info.cast(), &mut raw[..size]) {
        return status;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let Some(parsed) = parse_animation_scenario_packed(&raw[..size]) else {
        return STATUS_SUCCESS;
    };

    let caller_activity = current_thread_activity_id();
    let activity = create_activity_id();
    {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if composition::channel_batch_id(channel).is_none() {
            return STATUS_ACCESS_DENIED;
        }
        let ch = store.channels.entry(channel).or_default();
        if ch.animations.len() >= 4096 && !ch.animations.contains_key(&parsed.scenario_guid) {
            return STATUS_NO_MEMORY;
        }
        ch.animations.insert(
            parsed.scenario_guid,
            AnimationScenarioState {
                activity_id: activity,
                related_activity_id: caller_activity,
                ref_keys: HashMap::new(),
                total_refs: 0,
            },
        );
    }
    let related = caller_activity;
    emit_dcomp_animation_begin(channel, &parsed, &activity, &related);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionTelemetryAnimationScenarioReference(
    channel: u32,
    scenario_guid: *const c_void,
    unique_key: *const u64,
) -> NTSTATUS {
    if scenario_guid.is_null() || unique_key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut key_bytes = [0u8; 8];
    if let Err(status) = read_guest_exact(unique_key.cast(), &mut key_bytes) {
        return status;
    }
    let mut guid = GUID_ZERO;
    if let Err(status) = read_guest_exact(scenario_guid.cast(), &mut guid) {
        return status;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let key = u64::from_le_bytes(key_bytes);
    let caller_activity = current_thread_activity_id();
    let (activity, related) = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if composition::channel_batch_id(channel).is_none() {
            return STATUS_ACCESS_DENIED;
        }
        let ch = store.channels.entry(channel).or_default();
        if ch.animations.len() >= 4096 && !ch.animations.contains_key(&guid) {
            return STATUS_NO_MEMORY;
        }
        let entry = ch
            .animations
            .entry(guid)
            .or_insert_with(|| AnimationScenarioState {
                activity_id: create_activity_id(),
                related_activity_id: caller_activity,
                ref_keys: HashMap::new(),
                total_refs: 0,
            });
        if entry.total_refs >= 4096 {
            return STATUS_NO_MEMORY;
        }
        *entry.ref_keys.entry(key).or_default() += 1;
        entry.total_refs += 1;
        (entry.activity_id, entry.related_activity_id)
    };
    emit_dcomp_animation_ref_or_unref(
        &DESC_DCOMP_ANIMATION_REF,
        channel,
        &guid,
        key,
        &activity,
        &related,
    );
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionTelemetryAnimationScenarioUnreference(
    channel: u32,
    scenario_guid: *const c_void,
    unique_key: *const u64,
) -> NTSTATUS {
    if scenario_guid.is_null() || unique_key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut key_bytes = [0u8; 8];
    if let Err(status) = read_guest_exact(unique_key.cast(), &mut key_bytes) {
        return status;
    }
    let mut guid = GUID_ZERO;
    if let Err(status) = read_guest_exact(scenario_guid.cast(), &mut guid) {
        return status;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let key = u64::from_le_bytes(key_bytes);
    let caller_activity = current_thread_activity_id();
    let (activity, related) = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ch) = store.channels.get_mut(&channel) else {
            return STATUS_SUCCESS;
        };
        if let Some(entry) = ch.animations.get_mut(&guid) {
            let ids = (entry.activity_id, entry.related_activity_id);
            if let Some(count) = entry.ref_keys.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    entry.ref_keys.remove(&key);
                }
                entry.total_refs -= 1;
                if entry.total_refs == 0 {
                    ch.animations.remove(&guid);
                }
            }
            ids
        } else {
            (caller_activity, GUID_ZERO)
        }
    };
    emit_dcomp_animation_ref_or_unref(
        &DESC_DCOMP_ANIMATION_UNREF,
        channel,
        &guid,
        key,
        &activity,
        &related,
    );
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionTelemetrySetApplicationId(
    channel: u32,
    size: usize,
    app_id: *const u16,
) -> NTSTATUS {
    if app_id.is_null() || size == 0 || (size & 1) != 0 || size > APP_ID_MAX_BYTES {
        return STATUS_INVALID_PARAMETER;
    }
    let mut raw = [0u8; APP_ID_MAX_BYTES];
    if let Err(status) = read_guest_exact(app_id.cast(), &mut raw[..size]) {
        return status;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let units_count = size / 2;
    let mut decoded = Vec::with_capacity(units_count);
    for i in 0..units_count {
        let u = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        if u == 0 {
            break;
        }
        decoded.push(u);
    }

    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }
    let ch_state = store.channels.entry(channel).or_default();
    ch_state.app_id = decoded;
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionTelemetryTouchInteractionBegin(
    channel: u32,
    size: usize,
    info: *const c_void,
) -> NTSTATUS {
    if info.is_null() || size == 0 || size > TOUCH_BEGIN_MAX_BYTES {
        return STATUS_INVALID_PARAMETER;
    }
    let addr = info as usize;
    if (addr & 7) != 0 {
        return STATUS_DATATYPE_MISALIGNMENT;
    }
    if addr
        .checked_add(size)
        .is_none_or(|end| end > isize::MAX as usize)
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }
    let mut raw = [0u8; TOUCH_BEGIN_MAX_BYTES];
    if let Err(status) = read_guest_exact(info.cast(), &mut raw[..size]) {
        return status;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let Some(parsed) = parse_touch_begin_packed(&raw[..size]) else {
        return STATUS_SUCCESS;
    };

    let caller_activity = current_thread_activity_id();
    {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if composition::channel_batch_id(channel).is_none() {
            return STATUS_ACCESS_DENIED;
        }
        let ch_state = store.channels.entry(channel).or_default();
        if ch_state.touches.len() >= 4096 && !ch_state.touches.contains_key(&parsed.unique_key) {
            return STATUS_NO_MEMORY;
        }
        let mut begin = parsed;
        if begin.app_user_model_id.is_empty() {
            begin.app_user_model_id = ch_state.app_id.clone();
        }
        ch_state.touches.insert(begin.unique_key, TouchScenarioState {
            begin,
            last_update: None,
            activity_id: create_activity_id(),
            related_activity_id: caller_activity,
        });
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionTelemetryTouchInteractionUpdate(
    channel: u32,
    size: usize,
    info: *const c_void,
) -> NTSTATUS {
    if info.is_null() || size != TOUCH_UPDATE_INFO_BYTES {
        return STATUS_INVALID_PARAMETER;
    }
    let mut raw = [0u8; TOUCH_UPDATE_INFO_BYTES];
    if let Err(status) = read_guest_exact(info.cast(), &mut raw) {
        return status;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let upd = parse_touch_update(&raw);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(batch) = composition::channel_batch_id(channel) else {
        return STATUS_ACCESS_DENIED;
    };
    if let Some(entry) = store.channels.get_mut(&channel).and_then(|c| c.touches.get_mut(&upd.unique_key)) {
        entry.last_update = Some((upd, batch.wrapping_add(1).max(1), qpc_now()));
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionTelemetryTouchInteractionEnd(
    channel: u32,
    unique_key: *const u64,
) -> NTSTATUS {
    if unique_key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut key_bytes = [0u8; 8];
    if let Err(status) = read_guest_exact(unique_key.cast(), &mut key_bytes) {
        return status;
    }
    if composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let _ = &*PROVIDERS;
    prune_stale_channels(channel);

    let key = u64::from_le_bytes(key_bytes);
    let retired = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if composition::channel_batch_id(channel).is_none() {
            return STATUS_ACCESS_DENIED;
        }
        let ch_state = store.channels.entry(channel).or_default();
        ch_state.touches.remove(&key)
    };

    if let Some(touch) = retired {
        let saved = crate::teb::last_error();
        emit_confirmed_touch(channel, touch);
        crate::teb::set_last_error(saved);
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::teb;
    use crate::types::HANDLE;
    use std::ptr::addr_of_mut;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_STRIDE: usize = 0x4000;
    const TRACE_REALTIME: u32 = 0x100;
    const TRACE_EVENT_RECORD: u32 = 0x1000_0000;
    const WNODE_FLAG_TRACED_GUID: u32 = 0x0002_0000;

    #[derive(Clone)]
    struct CapturedEvent {
        provider: [u8; 16],
        id: u16,
        version: u8,
        channel: u8,
        level: u8,
        opcode: u8,
        task: u16,
        keyword: u64,
        activity: [u8; 16],
        user_data: Vec<u8>,
        extensions: Vec<(u16, Vec<u8>)>,
    }

    #[derive(Default)]
    struct CaptureLog {
        events: Vec<CapturedEvent>,
    }

    unsafe fn rd_unaligned<T: Copy>(p: *const u8, off: usize) -> T {
        p.add(off).cast::<T>().read_unaligned()
    }

    unsafe fn wr_unaligned<T: Copy>(p: *mut u8, off: usize, v: T) {
        p.add(off).cast::<T>().write_unaligned(v);
    }

    unsafe extern "win64" fn capture_callback(
        record: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = record as *const u8;
        let log = &mut *rd_unaligned::<*mut CaptureLog>(p, 104);
        let provider: [u8; 16] = rd_unaligned(p, 24);
        let id: u16 = rd_unaligned(p, 40);
        let version: u8 = rd_unaligned(p, 42);
        let channel: u8 = rd_unaligned(p, 43);
        let level: u8 = rd_unaligned(p, 44);
        let opcode: u8 = rd_unaligned(p, 45);
        let task: u16 = rd_unaligned(p, 46);
        let keyword: u64 = rd_unaligned(p, 48);
        let activity: [u8; 16] = rd_unaligned(p, 64);
        let ext_cnt: u16 = rd_unaligned(p, 84);
        let data_len: u16 = rd_unaligned(p, 86);
        let ext_ptr: *const u8 = rd_unaligned(p, 88);
        let data_ptr: *const u8 = rd_unaligned(p, 96);
        let user_data = if data_len == 0 || data_ptr.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data_ptr, data_len as usize).to_vec()
        };
        let mut extensions = Vec::new();
        if !ext_ptr.is_null() {
            for i in 0..ext_cnt as usize {
                let item = ext_ptr.add(i * 16);
                let ext_type: u16 = rd_unaligned(item, 2);
                let sz: u16 = rd_unaligned(item, 6);
                let dp: *const u8 = rd_unaligned(item, 8);
                let bytes = if sz == 0 || dp.is_null() {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(dp, sz as usize).to_vec()
                };
                extensions.push((ext_type, bytes));
            }
        }
        log.events.push(CapturedEvent {
            provider,
            id,
            version,
            channel,
            level,
            opcode,
            task,
            keyword,
            activity,
            user_data,
            extensions,
        });
        0
    }

    fn build_animation_packed(
        guid: &[u8; 16],
        name: &str,
        details: &str,
        priority: u16,
        flags: u16,
        qpc_init: u64,
        qpc_input: u64,
        intended_ms: u32,
        details_hash: u32,
    ) -> Vec<u8> {
        let name_u16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let det_u16: Vec<u16> = details.encode_utf16().chain(std::iter::once(0)).collect();
        let guid_off: u16 = 0x30;
        let name_off: u16 = guid_off + 16;
        let det_off: u16 = name_off + (name_u16.len() * 2) as u16;
        let total = det_off as usize + det_u16.len() * 2;
        let mut buf = vec![0u8; total];
        buf[0x00..0x02].copy_from_slice(&ANIMATION_PACKED_VERSION.to_le_bytes());
        buf[0x02..0x04].copy_from_slice(&(total as u16).to_le_bytes());
        buf[0x04..0x06].copy_from_slice(&priority.to_le_bytes());
        buf[0x06..0x08].copy_from_slice(&flags.to_le_bytes());
        buf[0x08..0x10].copy_from_slice(&qpc_init.to_le_bytes());
        buf[0x10..0x18].copy_from_slice(&qpc_input.to_le_bytes());
        buf[0x18..0x1c].copy_from_slice(&intended_ms.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&details_hash.to_le_bytes());
        buf[0x20..0x22].copy_from_slice(&guid_off.to_le_bytes());
        buf[0x22..0x24].copy_from_slice(&name_off.to_le_bytes());
        buf[0x24..0x26].copy_from_slice(&((name_u16.len() - 1) as u16).to_le_bytes());
        buf[0x26..0x28].copy_from_slice(&det_off.to_le_bytes());
        buf[0x28..0x2a].copy_from_slice(&((det_u16.len() - 1) as u16).to_le_bytes());
        buf[guid_off as usize..guid_off as usize + 16].copy_from_slice(guid);
        for (i, u) in name_u16.iter().enumerate() {
            let o = name_off as usize + i * 2;
            buf[o..o + 2].copy_from_slice(&u.to_le_bytes());
        }
        for (i, u) in det_u16.iter().enumerate() {
            let o = det_off as usize + i * 2;
            buf[o..o + 2].copy_from_slice(&u.to_le_bytes());
        }
        buf
    }

    fn build_touch_begin_packed(
        unique_key: u64,
        w: u16,
        h: u16,
        app_type: u32,
        lib_type: u32,
        app_id: &str,
    ) -> Vec<u8> {
        let app_u16: Vec<u16> = app_id.encode_utf16().chain(std::iter::once(0)).collect();
        let app_off: u16 = 0x20;
        let total = app_off as usize + app_u16.len() * 2;
        let mut buf = vec![0u8; total];
        buf[0x00..0x08].copy_from_slice(&unique_key.to_le_bytes());
        buf[0x08..0x0a].copy_from_slice(&(total as u16).to_le_bytes());
        buf[0x0a..0x0c].copy_from_slice(&w.to_le_bytes());
        buf[0x0c..0x0e].copy_from_slice(&h.to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&app_type.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&lib_type.to_le_bytes());
        buf[0x18..0x1a].copy_from_slice(&app_off.to_le_bytes());
        buf[0x1a..0x1c].copy_from_slice(&((app_u16.len() - 1) as u16).to_le_bytes());
        for (i, u) in app_u16.iter().enumerate() {
            let o = app_off as usize + i * 2;
            buf[o..o + 2].copy_from_slice(&u.to_le_bytes());
        }
        buf
    }

    unsafe fn create_channel() -> (HANDLE, u32) {
        let mut ch: HANDLE = null_mut();
        let mut sz: usize = 0x1000;
        let mut map: *mut c_void = null_mut();
        assert_eq!(
            composition::NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
            STATUS_SUCCESS
        );
        (ch, ch as usize as u32)
    }

    #[test]
    fn telemetry_syscalls_emit_verified_etw_and_correlate_activities() {
        unsafe {
            // Confirm exact win64 function pointer signatures for all 7 exports.
            let _: unsafe extern "win64" fn(u32, usize, *const c_void) -> NTSTATUS =
                NtDCompositionTelemetryAnimationScenarioBegin;
            let _: unsafe extern "win64" fn(u32, *const c_void, *const u64) -> NTSTATUS =
                NtDCompositionTelemetryAnimationScenarioReference;
            let _: unsafe extern "win64" fn(u32, *const c_void, *const u64) -> NTSTATUS =
                NtDCompositionTelemetryAnimationScenarioUnreference;
            let _: unsafe extern "win64" fn(u32, usize, *const u16) -> NTSTATUS =
                NtDCompositionTelemetrySetApplicationId;
            let _: unsafe extern "win64" fn(u32, usize, *const c_void) -> NTSTATUS =
                NtDCompositionTelemetryTouchInteractionBegin;
            let _: unsafe extern "win64" fn(u32, usize, *const c_void) -> NTSTATUS =
                NtDCompositionTelemetryTouchInteractionUpdate;
            let _: unsafe extern "win64" fn(u32, *const u64) -> NTSTATUS =
                NtDCompositionTelemetryTouchInteractionEnd;

            let (ch_h, cid) = create_channel();

            // Set a known caller thread ETW activity ID to verify RelatedActivityId correlation.
            let mut prev_act = GUID_ZERO;
            assert_eq!(
                advapi32::EventActivityIdControl(EVENT_ACTIVITY_CTRL_GET_ID, prev_act.as_mut_ptr()),
                0
            );
            let mut caller_act = [
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
                0xff, 0x01,
            ];
            assert_eq!(
                advapi32::EventActivityIdControl(2, caller_act.as_mut_ptr()),
                0
            );

            // Start a real-time guest ETW session.
            let mut prop_buf = [0u8; 512];
            let props = prop_buf.as_mut_ptr();
            wr_unaligned(props, 0, 512u32);
            wr_unaligned(props, 40, 2u32);
            wr_unaligned(props, 44, WNODE_FLAG_TRACED_GUID);
            wr_unaligned(props, 48, 64u32);
            wr_unaligned(props, 64, TRACE_REALTIME);
            wr_unaligned(props, 116, 120u32);
            let session_name: Vec<u16> = "Tgl110-Telemetry-Session\0".encode_utf16().collect();
            let mut session = 0u64;
            assert_eq!(
                advapi32::StartTraceW(&mut session, session_name.as_ptr(), props),
                0
            );
            for prov in [
                DWM_CORE_PROVIDER_GUID,
                DCOMP_PROVIDER_GUID,
            ] {
                assert_eq!(
                    advapi32::EnableTraceEx2(session, prov.as_ptr(), 1, 5, u64::MAX, 0, 0, null()),
                    0
                );
            }

            let mut log_buf = [0u8; 448];
            let log_ptr = log_buf.as_mut_ptr();
            let mut captured = CaptureLog::default();
            wr_unaligned(log_ptr, 8, session_name.as_ptr());
            wr_unaligned(log_ptr, 28, TRACE_REALTIME | TRACE_EVENT_RECORD);
            wr_unaligned(log_ptr, 424, capture_callback as *const ());
            wr_unaligned(log_ptr, 440, addr_of_mut!(captured));
            let reader = advapi32::OpenTraceW(log_ptr);
            assert_ne!(reader, u64::MAX);

            teb::set_last_error(0x1100_0001);

            // 1. SetApplicationId with odd-aligned UTF-16LE buffer.
            let app_u16: Vec<u16> = "Contoso.DCompApp\0".encode_utf16().collect();
            let mut app_unaligned = vec![0x5au8; app_u16.len() * 2 + 2];
            for (i, u) in app_u16.iter().enumerate() {
                app_unaligned[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(
                    cid,
                    app_u16.len() * 2,
                    app_unaligned.as_ptr().add(1).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x1100_0001);

            // 2. AnimationScenario Begin -> Reference (odd-aligned) -> Unreference (odd-aligned).
            let scen_guid: [u8; 16] = [
                0xa1, 0xb2, 0xc3, 0xd4, 0x05, 0x06, 0x07, 0x08, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60,
                0x70, 0x80,
            ];
            let anim_packed = build_animation_packed(
                &scen_guid,
                "ScrollBounce",
                "ListView",
                2,
                1,
                qpc_now(),
                qpc_now(),
                250,
                0x1234_5678,
            );
            // Ensure 8-byte alignment for AnimationScenarioBegin.
            let mut anim_aligned = vec![0u64; (anim_packed.len() + 7) / 8];
            std::ptr::copy_nonoverlapping(
                anim_packed.as_ptr(),
                anim_aligned.as_mut_ptr().cast(),
                anim_packed.len(),
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(
                    cid,
                    anim_packed.len(),
                    anim_aligned.as_ptr().cast()
                ),
                STATUS_SUCCESS
            );

            let mut odd_guid = [0xccu8; 18];
            odd_guid[1..17].copy_from_slice(&scen_guid);
            let mut odd_key = [0xddu8; 10];
            odd_key[1..9].copy_from_slice(&0xdead_beef_cafe_0001u64.to_le_bytes());
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    cid,
                    odd_guid.as_ptr().add(1).cast(),
                    odd_key.as_ptr().add(1).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioUnreference(
                    cid,
                    odd_guid.as_ptr().add(1).cast(),
                    odd_key.as_ptr().add(1).cast()
                ),
                STATUS_SUCCESS
            );

            // 3. TouchInteraction Begin -> Update (odd-aligned) -> End (odd-aligned).
            let touch_key = 0x7777_8888_9999_aaaau64;
            let touch_packed =
                build_touch_begin_packed(touch_key, 1920, 1080, 1, 2, "Contoso.TouchApp");
            let mut touch_aligned = vec![0u64; (touch_packed.len() + 7) / 8];
            std::ptr::copy_nonoverlapping(
                touch_packed.as_ptr(),
                touch_aligned.as_mut_ptr().cast(),
                touch_packed.len(),
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(
                    cid,
                    touch_packed.len(),
                    touch_aligned.as_ptr().cast()
                ),
                STATUS_SUCCESS
            );

            let mut upd_odd = [0xeeu8; TOUCH_UPDATE_INFO_BYTES + 2];
            upd_odd[1..9].copy_from_slice(&touch_key.to_le_bytes());
            upd_odd[9..17].copy_from_slice(&qpc_now().to_le_bytes());
            upd_odd[17..25].copy_from_slice(&qpc_now().to_le_bytes());
            upd_odd[25..33].copy_from_slice(&qpc_now().to_le_bytes());
            upd_odd[33..37].copy_from_slice(&2u32.to_le_bytes()); // PT_TOUCH
            upd_odd[37..39].copy_from_slice(&1u16.to_le_bytes()); // touch_points
            upd_odd[41..45].copy_from_slice(&7u32.to_le_bytes()); // manipulation_frame
            upd_odd[45..49].copy_from_slice(&9u32.to_le_bytes()); // pointer_frame
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionUpdate(
                    cid,
                    TOUCH_UPDATE_INFO_BYTES,
                    upd_odd.as_ptr().add(1).cast()
                ),
                STATUS_SUCCESS
            );

            // Confirm the channel's next submission on a real device.
            let mut dev: *mut c_void = null_mut();
            use crate::misc::dcomp;
            assert_eq!(dcomp::DCompositionCreateDevice(null_mut(), &dcomp::IID_IDCompositionDevice, &mut dev), 0);
            let vtbl = *dev.cast::<*const usize>();
            let commit: unsafe extern "win64" fn(*mut c_void) -> i32 = std::mem::transmute(*vtbl.add(3));
            let release: unsafe extern "win64" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
            assert!(composition::commit_channel(cid, None, |_| true).is_ok());
            assert_eq!(commit(dev), 0);
            release(dev);
            teb::set_last_error(0x1100_0001);
            let mut end_odd = [0xffu8; 10];
            end_odd[1..9].copy_from_slice(&touch_key.to_le_bytes());
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionEnd(cid, end_odd.as_ptr().add(1).cast()),
                STATUS_SUCCESS
            );

            assert_eq!(teb::last_error(), 0x1100_0001);
            assert_eq!(advapi32::StopTraceW(session, null(), props), 0);
            assert_eq!(advapi32::ProcessTrace(&reader, 1, null(), null()), 0);
            assert_eq!(advapi32::CloseTrace(reader), 0);

            // Verify event IDs, correlation, and TraceLogging schemas.
            let has_evt = |prov: [u8; 16], id: u16, opc: u8| {
                captured
                    .events
                    .iter()
                    .find(|e| e.provider == prov && e.id == id && e.opcode == opc)
            };
            let ev_begin = has_evt(DCOMP_PROVIDER_GUID, 50, 0).expect("DCOMP begin 50");
            let ev_ref = has_evt(DCOMP_PROVIDER_GUID, 51, 0).expect("DCOMP ref 51");
            let ev_unref = has_evt(DCOMP_PROVIDER_GUID, 52, 0).expect("DCOMP unref 52");
            assert_eq!(ev_begin.version, 0);
            assert_eq!(ev_begin.channel, 16);
            assert_eq!(ev_begin.keyword, 0x8000_0000_0000_0022);
            assert_eq!(ev_begin.level, 5);
            assert_eq!(ev_begin.task, 37);
            assert_eq!(ev_begin.activity, ev_ref.activity);
            assert_eq!(ev_ref.activity, ev_unref.activity);
            assert_ne!(ev_begin.activity, GUID_ZERO);
            assert!(ev_begin
                .extensions
                .iter()
                .any(|(t, d)| *t == 1 && d.as_slice() == caller_act));

            // Reference activity alone cannot produce compositor frame statistics.
            for id in [237, 238, 239, 259] {
                assert!(has_evt(DWM_CORE_PROVIDER_GUID, id, 0).is_none());
            }
            let ev_tb = has_evt(DWM_CORE_PROVIDER_GUID, 173, 0).expect("Touch begin 173");
            let ev_tu = has_evt(DWM_CORE_PROVIDER_GUID, 174, 0).expect("Touch update 174");
            let ev_te = has_evt(DWM_CORE_PROVIDER_GUID, 178, 0).expect("Touch end 178");
            for id in [330, 357, 175, 332] {
                assert!(has_evt(DWM_CORE_PROVIDER_GUID, id, 0).is_none());
            }
            assert_eq!(ev_tb.activity, ev_tu.activity);
            assert_eq!(ev_tb.activity, ev_te.activity);
            let frame = rd_u64(&ev_te.user_data, 8);
            assert_eq!(rd_u64(&ev_tb.user_data, 12), frame);
            assert_eq!(rd_u64(&ev_tu.user_data, 32), frames::query_statistics(frame).unwrap().0.start_time);
            assert_eq!(rd_u64(&ev_tb.user_data, 0), touch_key);
            assert_eq!(rd_u16(&ev_tb.user_data, 8), 1920);
            assert_eq!(rd_u16(&ev_tb.user_data, 10), 1080);

            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch_h),
                STATUS_SUCCESS
            );
            assert_eq!(
                advapi32::EventActivityIdControl(2, prev_act.as_mut_ptr()),
                0
            );
        }
    }

    #[test]
    fn telemetry_syscalls_validate_errors_misalignment_and_guard_pages() {
        unsafe {
            let (ch_h, cid) = create_channel();
            let bogus_cid = 0x7fff_fffeu32;

            let aligned_buf = [0u64; 32];
            let p_aligned: *const c_void = aligned_buf.as_ptr().cast();
            let p_misaligned: *const c_void = aligned_buf.as_ptr().cast::<u8>().add(2).cast();
            let guid = [0x42u8; 16];
            let key = 0x1234u64;

            // Parameter errors.
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(cid, 0x30, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(cid, 0x2e, p_aligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(cid, 0xf2, p_aligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(cid, 0x31, p_aligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(cid, 0x30, p_misaligned),
                STATUS_DATATYPE_MISALIGNMENT
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(bogus_cid, 0x30, p_aligned),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(cid, null(), &key),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    cid,
                    guid.as_ptr().cast(),
                    null()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    bogus_cid,
                    guid.as_ptr().cast(),
                    &key
                ),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioUnreference(cid, null(), &key),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioUnreference(
                    bogus_cid,
                    guid.as_ptr().cast(),
                    &key
                ),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(cid, 0, aligned_buf.as_ptr().cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(cid, 3, aligned_buf.as_ptr().cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(cid, 0x12e, aligned_buf.as_ptr().cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(cid, 4, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(bogus_cid, 4, aligned_buf.as_ptr().cast()),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(cid, 0, p_aligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(cid, 0xc9, p_aligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(cid, 0x20, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(cid, 0x20, p_misaligned),
                STATUS_DATATYPE_MISALIGNMENT
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(bogus_cid, 0x20, p_aligned),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(
                NtDCompositionTelemetryTouchInteractionUpdate(cid, 0x3f, p_aligned),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionUpdate(cid, 0x40, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionUpdate(bogus_cid, 0x40, p_aligned),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(
                NtDCompositionTelemetryTouchInteractionEnd(cid, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionEnd(bogus_cid, &key),
                STATUS_ACCESS_DENIED
            );

            // Guard-page straddle tests (0x4000 stride).
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            let boundary = pair.add(PAGE_STRIDE);

            // 8-byte aligned straddles across boundary -> STATUS_ACCESS_VIOLATION.
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioBegin(cid, 0x30, boundary.sub(0x10).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(cid, 0x20, boundary.sub(0x10).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    cid,
                    boundary.sub(8).cast(),
                    &key
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    cid,
                    guid.as_ptr().cast(),
                    boundary.sub(4).cast()
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioUnreference(
                    cid,
                    boundary.sub(8).cast(),
                    &key
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetrySetApplicationId(cid, 0x10, boundary.sub(8).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionUpdate(cid, 0x40, boundary.sub(0x20).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionEnd(cid, boundary.sub(4).cast()),
                STATUS_ACCESS_VIOLATION
            );

            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch_h),
                STATUS_SUCCESS
            );

            // Destroyed channel now returns STATUS_ACCESS_DENIED.
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionEnd(cid, &key),
                STATUS_ACCESS_DENIED
            );
        }
    }

    #[test]
    fn active_listener_level_and_group_gating_prevent_unsolicited_events() {
        unsafe {
            let (ch_h, cid) = create_channel();

            // 1. Session with NO providers enabled receives zero events.
            let mut prop_buf = [0u8; 512];
            let props = prop_buf.as_mut_ptr();
            wr_unaligned(props, 0, 512u32);
            wr_unaligned(props, 40, 2u32);
            wr_unaligned(props, 44, WNODE_FLAG_TRACED_GUID);
            wr_unaligned(props, 48, 64u32);
            wr_unaligned(props, 64, TRACE_REALTIME);
            wr_unaligned(props, 116, 120u32);
            let sname: Vec<u16> = "Tgl110-Gate-Session\0".encode_utf16().collect();
            let mut session = 0u64;
            assert_eq!(
                advapi32::StartTraceW(&mut session, sname.as_ptr(), props),
                0
            );

            let scen_guid: [u8; 16] = [0x90; 16];
            let key = 0x5555_6666u64;
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    cid,
                    scen_guid.as_ptr().cast(),
                    &key
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioUnreference(
                    cid,
                    scen_guid.as_ptr().cast(),
                    &key
                ),
                STATUS_SUCCESS
            );
            assert_eq!(advapi32::FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 0);

            // 2. Level-4 enable on DWM_CORE + telemetry group enable (0x20).
            assert_eq!(
                advapi32::EnableTraceEx2(
                    session,
                    DWM_CORE_PROVIDER_GUID.as_ptr(),
                    1,
                    4,
                    u64::MAX,
                    0,
                    0,
                    null()
                ),
                0
            );
            let telemetry_group: [u8; 16] = [
                0x1a, 0x73, 0x50, 0x4f, 0xcf, 0x89, 0x82, 0x47, 0xb3, 0xe0, 0xdc, 0xe8, 0xc9, 0x04,
                0x76, 0xba,
            ];
            let mut group_params = [0u8; 48];
            wr_unaligned(group_params.as_mut_ptr(), 0, 2u32); // Version = 2
            wr_unaligned(group_params.as_mut_ptr(), 4, 0x20u32); // PROVIDER_GROUP
            assert_eq!(
                advapi32::EnableTraceEx2(
                    session,
                    telemetry_group.as_ptr(),
                    1,
                    5,
                    u64::MAX,
                    0,
                    0,
                    group_params.as_ptr()
                ),
                0
            );

            let mut log_buf = [0u8; 448];
            let log_ptr = log_buf.as_mut_ptr();
            let mut captured = CaptureLog::default();
            wr_unaligned(log_ptr, 8, sname.as_ptr());
            wr_unaligned(log_ptr, 28, TRACE_REALTIME | TRACE_EVENT_RECORD);
            wr_unaligned(log_ptr, 424, capture_callback as *const ());
            wr_unaligned(log_ptr, 440, addr_of_mut!(captured));
            let reader = advapi32::OpenTraceW(log_ptr);
            assert_ne!(reader, u64::MAX);

            let scen_guid2: [u8; 16] = [0x91; 16];
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioReference(
                    cid,
                    scen_guid2.as_ptr().cast(),
                    &key
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionTelemetryAnimationScenarioUnreference(
                    cid,
                    scen_guid2.as_ptr().cast(),
                    &key
                ),
                STATUS_SUCCESS
            );

            let touch = build_touch_begin_packed(key, 800, 600, 1, 2, "Guest");
            let mut aligned = [0u64; 25];
            std::ptr::copy_nonoverlapping(touch.as_ptr(), aligned.as_mut_ptr().cast(), touch.len());
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionBegin(
                    cid,
                    touch.len(),
                    aligned.as_ptr().cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionTelemetryTouchInteractionEnd(cid, &key),
                STATUS_SUCCESS
            );
            assert_eq!(advapi32::StopTraceW(session, null(), props), 0);
            assert_eq!(advapi32::ProcessTrace(&reader, 1, null(), null()), 0);
            assert_eq!(advapi32::CloseTrace(reader), 0);

            assert!(!captured
                .events
                .iter()
                .any(|e| e.provider == DWM_CORE_PROVIDER_GUID));
            assert!(captured.events.is_empty());

            // EnumerateTraceGuidsEx finds registered DWM_CORE provider.
            let mut needed = 0u32;
            assert_eq!(
                advapi32::EnumerateTraceGuidsEx(
                    1,
                    DWM_CORE_PROVIDER_GUID.as_ptr(),
                    16,
                    null_mut(),
                    0,
                    &mut needed
                ),
                122
            );
            assert!(needed >= 24);

            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch_h),
                STATUS_SUCCESS
            );
        }
    }
}
