//! Guest-local WDDM Desktop Output Duplication (`OUTPUTDUPL`) syscalls for `win32u.dll`.
//!
//! # Exports
//! - `NtGdiDdDDICreateOutputDupl` (`D3DKMT_CREATE_OUTPUTDUPL`, 48 B; 4 B out at `+0x0c`)
//! - `NtGdiDdDDIDestroyOutputDupl` (`const D3DKMT_DESTROY_OUTPUTDUPL`, 12 B read-only)
//! - `NtGdiDdDDIOutputDuplGetFrameInfo` (`D3DKMT_OUTPUTDUPL_GET_FRAMEINFO`, 56 B)
//! - `NtGdiDdDDIOutputDuplGetMetaData` (`D3DKMT_OUTPUTDUPL_METADATA`, 32 B + optional buffer)
//! - `NtGdiDdDDIOutputDuplReleaseFrame` (`D3DKMT_OUTPUTDUPL_RELEASE_FRAME`, 12 B; 4 B out at `+0x08`)
//!
//! - `NtGdiDdDDIOutputDuplGetPointerShapeData` (56 B + initial color cursor bitmap)
//! - `NtHWCursorUpdatePointer` (`(const Pos24*, const Shape24*) -> NTSTATUS`, no DWM gate)
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB + WDK inspection)
//! - Windows 11 `10.0.26100.863` retail `dxgkrnl.sys` (ImageBase `0x1c0000000`, matching PDB),
//!   `win32kbase.sys` (ImageBase `0x1c0000000`, matching PDB),
//!   and Windows 10/11 retail `win32u.dll` syscall stubs:
//!   - `win32kbase!NtHWCursorUpdatePointer` (`0x16cd60..0x16d07d`),
//!     `dxgkrnl!DxgkWin32kSetPointerPosition` (`0x3d8ba0`),
//!     `dxgkrnl!DxgkWin32kSetPointerShape` (`0x3f87a0`),
//!     `dxgkrnl!DxgkSetPointerPosition` (`0x29d650`),
//!     `dxgkrnl!DxgkSetPointerShape` (`0x296e80`),
//!     `OUTPUTDUPL_MGR::ProcessPointerPositionChange` (`0x314c40`),
//!     `OUTPUTDUPL_MGR::ProcessPointerShapeChange` (`0x39e560`).
//!   - `DxgkCreateOutputDupl` (`0x3e53d0`), `IsOutputDuplAllowedForVidPn` (`0x17cc74`),
//!     `OUTPUTDUPL_MGR::CreateOutputDuplication` (`0x3e608b`), `OUTPUTDUPL_CONTEXT::Initialize`
//!     (`0x3f7634`), `InitializeMaxActiveOutputDuplApps` (`0x3de594`, default limit 4).
//!   - `DxgkDestroyOutputDupl` (`0x41a850`, idempotent `STATUS_SUCCESS` at `0x1d0b75`,
//!     abandons every registered keyed mutex via `~DXGDXGIKEYEDMUTEX` at `0x1d0be1`).
//!   - `DxgkOutputDuplGetFrameInfo` (`0x31adc0`, `0x317ee0..0x318049`).
//!   - `DxgkOutputDuplGetMetaData` (`0x2d0cb0`, `0x2d0db0..0x2d0e29`, `0x317c85..0x317cd4`).
//!   - `DxgkOutputDuplGetPointerShapeData` (`0x3ed680`, `0x3bc168`, `0x3bc390`).
//!   - `DxgkOutputDuplReleaseFrame` (`0x2d0fc0`, `0x3148b1..0x314a97`).
//!   - `OutputDuplThunks::RunThunk` / `RunForAdapter` (`0x3190ab..0x3192fa`): invalid
//!     `hAdapter` returns `STATUS_INVALID_PARAMETER` on `Create`, vs `STATUS_NOT_FOUND` on
//!     `Destroy` / `GetFrameInfo` / `GetMetaData` / `ReleaseFrame`.
//! - Microsoft WDK `shared/d3dkmthk.h` x64 packet definitions.
//!
//! # Scope & documented limits
//! - `CreateOutputDupl` captures one live guest desktop snapshot via
//!   `cap171::composite_guest_desktop_bgra` for the target virtual monitor's exact bounds,
//!   acquires slot `0`'s keyed mutex at key `0`, uploads BGRA pixels to the live D3D11
//!   keyed NT shared `Texture2D`, activates the context with a full-output dirty rect
//!   `(0, 0, width, height)`, and releases slot `0` to key `1`.
//! - Only live D3D11 `D3D11_USAGE_DEFAULT` single-sampled 1-mip 1-slice 32-bpp BGRA
//!   (`B8G8R8A8_UNORM`) keyed NT shared `Texture2D` handles whose
//!   dimensions exactly match the guest virtual monitor are accepted. Pure KMT shared
//!   allocations, non-BGRA/non-2D/mismatched-size surfaces, stale handles, and aliased
//!   slots are rejected honestly.
//! - Subsequent updates come from hardware cursor packets or full-screen
//!   presents of local KMT primaries. No partial blits or move rectangles.

use super::*;
use crate::d3d11::resources::{ResourceCore, ResourceKind};
use crate::d3d11::types::{misc_flag, usage};
use crate::handles;
use crate::kernel32::guest::{read as read_packet, OutputBatch};
use crate::kernel32::memory::write_guest_io_bytes;
use crate::kernel32::time::interrupt_time_100ns;
use crate::macos::display::{monitors, Monitor};
use crate::misc::dwmapi::DwmIsCompositionEnabled;
use crate::misc::win32u::cap171::{check_desktop_capture_rights, composite_guest_desktop_bgra};
use crate::misc::win32u::keyed_mutex::{LocalKey, NtShare};
use crate::teb;
use crate::types::{BOOL, FALSE, S_OK};
use crate::user32::cursor::duplication_cursor;
use std::sync::Arc;

mod hwcursor;
use hwcursor::POINTER_SHAPE_TYPE_COLOR;

const ALREADY_DISCONNECTED: NTSTATUS = 0x8000_0025u32 as i32;
const UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as i32;
const BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;
const TYPE_MISMATCH: NTSTATUS = 0xc000_0024u32 as i32;
const INSTANCE_NOT_AVAILABLE: NTSTATUS = 0xc000_00abu32 as i32;
const NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;
const ALREADY_REGISTERED: NTSTATUS = 0xc000_0718u32 as i32;
const CANT_ACCESS_ACTIVE_VIDPN: NTSTATUS = 0xc01e_0343u32 as i32;

const CREATE_PACKET_SIZE: usize = 0x30;
const DESTROY_PACKET_SIZE: usize = 0x0c;
const GET_FRAME_INFO_PACKET_SIZE: usize = 0x38;
const GET_META_DATA_PACKET_SIZE: usize = 0x20;
const RELEASE_FRAME_PACKET_SIZE: usize = 0x0c;

const OUTPUTDUPL_CREATE_MAX_KEYEDMUTXES: u32 = 3;
const MAX_ACTIVE_CONTEXTS: usize = 4;

const META_TYPE_DIRTY_RECTS: i32 = 0;
const META_TYPE_MOVE_RECTS: i32 = 1;
const DIRTY_RECT_BYTES: usize = 16;

const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceIdentity {
    core_ptr: usize,
    share_ptr: usize,
}

impl SurfaceIdentity {
    fn conflicts_with(self, other: Self) -> bool {
        self.core_ptr == other.core_ptr || self.share_ptr == other.share_ptr
    }
}

struct SurfaceSlot {
    core: Arc<ResourceCore>,
    share: Arc<NtShare>,
    local: Arc<LocalKey>,
}

impl SurfaceSlot {
    fn identity(&self) -> SurfaceIdentity {
        SurfaceIdentity {
            core_ptr: Arc::as_ptr(&self.core) as usize,
            share_ptr: Arc::as_ptr(&self.share) as usize,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PointerPosition {
    x: i32,
    y: i32,
    visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PointerShape {
    shape_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    hot_x: i32,
    hot_y: i32,
    pixels: Vec<u8>,
}

#[derive(Clone, Default)]
struct FrameSlot {
    has_desktop_frame: bool,
    last_present_time: i64,
    accumulated_frames: u32,
    dirty_rect: [i32; 4],
    last_mouse_update_time: i64,
    pointer_pos: Option<PointerPosition>,
    pointer_shape: Option<Arc<PointerShape>>,
}

impl FrameSlot {
    fn is_empty(&self) -> bool {
        !self.has_desktop_frame && self.pointer_pos.is_none() && self.pointer_shape.is_none()
    }

    fn apply_pointer_update(
        &mut self,
        timestamp: i64,
        pos: PointerPosition,
        shape: Option<Arc<PointerShape>>,
    ) {
        self.last_mouse_update_time = timestamp;
        self.pointer_pos = Some(pos);
        if let Some(shape) = shape {
            self.pointer_shape = Some(shape);
        }
    }
}

struct PendingReservation {
    id: u64,
    surfaces: Vec<SurfaceIdentity>,
}

struct Context {
    width: u32,
    height: u32,
    surfaces: Vec<SurfaceSlot>,
    current_km_idx: u32,
    frame_info_read: bool,
    last_mouse_timestamp: i64,
    current: FrameSlot,
    accumulated: FrameSlot,
}

impl Context {
    fn next_mouse_timestamp(&mut self) -> i64 {
        let now = (interrupt_time_100ns() as i64).max(1);
        let ts = if now > self.last_mouse_timestamp {
            now
        } else {
            self.last_mouse_timestamp.saturating_add(1)
        };
        self.last_mouse_timestamp = ts;
        ts
    }

    /// Must only be invoked after releasing `DUPL` state lock so neither
    /// `NtShare::abandon`/`Drop` nor `ResourceCore::drop` nests under it.
    fn abandon_and_drop(self) {
        for slot in &self.surfaces {
            slot.share.abandon();
        }
        drop(self);
    }
}

enum Entry {
    Pending(PendingReservation),
    Active(Context),
}

impl Entry {
    fn aliases(&self, candidates: &[SurfaceIdentity]) -> bool {
        match self {
            Entry::Pending(pending) => pending
                .surfaces
                .iter()
                .any(|&e| candidates.iter().any(|&c| e.conflicts_with(c))),
            Entry::Active(ctx) => ctx
                .surfaces
                .iter()
                .map(SurfaceSlot::identity)
                .any(|e| candidates.iter().any(|&c| e.conflicts_with(c))),
        }
    }
}

#[derive(Default)]
struct DuplState {
    software_cursor: bool,
    next_reservation_id: u64,
    entries: HashMap<(u64, u32), Entry>,
}

fn dupl_state() -> MutexGuard<'static, DuplState> {
    static STATE: OnceLock<Mutex<DuplState>> = OnceLock::new();
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn register_exit_teardown_once() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        crate::process::register_exit_hook(teardown_all);
    });
}

fn abandon_contexts(contexts: Vec<Context>) {
    for ctx in contexts {
        ctx.abandon_and_drop();
    }
}

fn drain_matching(state: &mut DuplState, mut pred: impl FnMut(&(u64, u32)) -> bool) -> Vec<Context> {
    let keys: Vec<(u64, u32)> = state.entries.keys().copied().filter(|k| pred(k)).collect();
    let mut active = Vec::new();
    for key in keys {
        if let Some(Entry::Active(ctx)) = state.entries.remove(&key) {
            active.push(ctx);
        }
    }
    active
}

fn teardown_stale_luids(live_luid: u64) {
    let stale = drain_matching(&mut dupl_state(), |&(luid, _)| luid != live_luid);
    abandon_contexts(stale);
}

// SESSION -> DUPL. Acquired frames keep their original metadata until
// ReleaseFrame. Discard unconsumed hardware shapes on the mode transition.
pub(in crate::misc::win32u) fn set_software_cursor(enabled: bool) {
    let mut state = dupl_state();
    state.software_cursor = enabled;
    if enabled {
        for entry in state.entries.values_mut() {
            let Entry::Active(ctx) = entry else { continue };
            ctx.accumulated = FrameSlot::default();
            if !ctx.frame_info_read {
                ctx.current.pointer_pos = None;
                ctx.current.pointer_shape = None;
                ctx.current.last_mouse_update_time = 0;
            }
        }
    }
}

fn deliver_hw_cursor(
    luid: u64,
    monitor_id: u32,
    mon_w: u32,
    mon_h: u32,
    pos: PointerPosition,
    shape: Option<PointerShape>,
) {
    let stale = {
        let mut state = dupl_state();
        if state.software_cursor {
            return;
        }
        let mut removed = drain_matching(&mut state, |&(entry_luid, _)| entry_luid != luid);
        match state.entries.get_mut(&(luid, monitor_id)) {
            Some(Entry::Active(ctx)) if ctx.width == mon_w && ctx.height == mon_h => {
                let ts = ctx.next_mouse_timestamp();
                let shape_arc = shape.map(Arc::new);
                if ctx.frame_info_read {
                    ctx.accumulated.apply_pointer_update(ts, pos, shape_arc);
                } else {
                    ctx.current.apply_pointer_update(ts, pos, shape_arc);
                    let local = &ctx.surfaces[ctx.current_km_idx as usize].local;
                    if local.acquire(0, 0) == STATUS_SUCCESS {
                        let _ = local.release(1);
                    }
                }
            }
            Some(Entry::Active(_)) => {
                if let Some(Entry::Active(ctx)) = state.entries.remove(&(luid, monitor_id)) {
                    removed.push(ctx);
                }
            }
            _ => {}
        }
        removed
    };
    abandon_contexts(stale);
}

/// Serialize final close with publication, in the same DUPL -> adapters
/// lock order used by creation. A reopen must never inherit an old frame.
pub(in crate::misc::win32u) fn close_adapter(
    close: impl FnOnce() -> Result<Option<u64>>,
) -> NTSTATUS {
    let mut state = dupl_state();
    let luid = match close() {
        Ok(Some(luid)) => luid,
        Ok(None) => return STATUS_SUCCESS,
        Err(st) => return st,
    };
    let removed = drain_matching(&mut state, |&(id, _)| id == luid);
    drop(state);
    abandon_contexts(removed);
    STATUS_SUCCESS
}

/// Tear down and abandon all OutputDupl contexts (and cancel pending creations)
/// bound to virtual monitor `monitor_id`. Safe to call on VidPN exclusive owner
/// transitions or monitor mode/geometry changes. Must be called without holding
/// `output_owners()`, display locks, or `keyed_mutex::registry()`.
pub(crate) fn teardown_monitor(monitor_id: u32) {
    let removed = drain_matching(&mut dupl_state(), |&(_, entry_monitor)| entry_monitor == monitor_id);
    abandon_contexts(removed);
}

/// Tear down and abandon all OutputDupl contexts process-wide (process exit or
/// full display topology reset). Must be called without holding display, adapter,
/// or keyed-mutex locks.
pub(crate) fn teardown_all() {
    let removed = drain_matching(&mut dupl_state(), |_| true);
    abandon_contexts(removed);
}

struct PendingGuard {
    key: (u64, u32),
    id: u64,
    armed: bool,
}

impl PendingGuard {
    fn new(key: (u64, u32), id: u64) -> Self {
        Self {
            key,
            id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = dupl_state();
        if matches!(
            state.entries.get(&self.key),
            Some(Entry::Pending(p)) if p.id == self.id
        ) {
            state.entries.remove(&self.key);
        }
    }
}

/// Ensures slot 0's keyed mutex is returned to key `0` on any failure before
/// context publication, rather than dropping an owned `LocalKey` and spuriously
/// abandoning the caller's surface on a failed `CreateOutputDupl`.
struct HeldSlot0<'a> {
    local: &'a LocalKey,
    armed: bool,
}

impl<'a> HeldSlot0<'a> {
    fn new(local: &'a LocalKey) -> Self {
        Self { local, armed: true }
    }

    fn release_to_consumer(mut self) -> NTSTATUS {
        self.armed = false;
        self.local.release(1)
    }
}

impl Drop for HeldSlot0<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.local.release(0);
        }
    }
}

fn monitor_dimensions(monitor: &Monitor) -> Result<(u32, u32)> {
    let width = u32::try_from(monitor.rect.width())
        .ok()
        .filter(|&w| w > 0)
        .ok_or(UNSUPPORTED)?;
    let height = u32::try_from(monitor.rect.height())
        .ok()
        .filter(|&h| h > 0)
        .ok_or(UNSUPPORTED)?;
    Ok((width, height))
}

fn resolve_monitor(source_id: u32) -> Result<Monitor> {
    let list = monitors();
    if list.is_empty() {
        return Err(UNSUPPORTED);
    }
    list.get(source_id as usize).cloned().ok_or(INVALID_SOURCE)
}

fn resolve_create_target(h_adapter: u32, source_id: u32) -> Result<(u64, Monitor, u32, u32)> {
    let luid = match adapter::current_luid(h_adapter) {
        Ok(luid) => luid,
        Err(REMOVED) => {
            teardown_stale_luids(dxgi::adapter_luid());
            return Err(REMOVED);
        }
        Err(other) => return Err(other),
    };
    let monitor = resolve_monitor(source_id)?;
    let (mon_w, mon_h) = monitor_dimensions(&monitor)?;
    Ok((luid, monitor, mon_w, mon_h))
}

fn resolve_thunk_target(h_adapter: u32, source_id: u32) -> Result<(u64, Monitor, u32, u32)> {
    let luid = match adapter::current_luid(h_adapter) {
        Ok(luid) => luid,
        // Retail OutputDuplThunks::RunThunk -> RunForAdapter returns STATUS_NOT_FOUND
        // when hAdapter does not resolve to an open DXGADAPTER.
        Err(INVALID) => return Err(NOT_FOUND),
        Err(REMOVED) => {
            teardown_stale_luids(dxgi::adapter_luid());
            return Err(REMOVED);
        }
        Err(other) => return Err(other),
    };
    let monitor = resolve_monitor(source_id)?;
    let (mon_w, mon_h) = monitor_dimensions(&monitor)?;
    Ok((luid, monitor, mon_w, mon_h))
}

unsafe fn required_keyed_mutex_count(monitor_id: u32, composition_ui_only: bool) -> Result<u32> {
    let owner_type = dxgi::vidpn_owner_type(monitor_id);
    let mut dwm_enabled: BOOL = FALSE;
    let composited = DwmIsCompositionEnabled(&mut dwm_enabled) == S_OK && dwm_enabled != FALSE;
    let shared_owner = owner_type == 1 || (owner_type == 0 && composited);
    if shared_owner {
        Ok(1)
    } else if composition_ui_only {
        Err(CANT_ACCESS_ACTIVE_VIDPN)
    } else {
        Ok(OUTPUTDUPL_CREATE_MAX_KEYEDMUTXES)
    }
}

fn validate_d3d11_target(core: &Arc<ResourceCore>, mon_w: u32, mon_h: u32) -> Result {
    let removed = *core
        .device
        .removed_reason
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if removed != S_OK {
        return Err(REMOVED);
    }
    let ResourceKind::Texture2D(desc) = core.kind else {
        return Err(INVALID);
    };
    let required_misc = misc_flag::SHARED_NTHANDLE | misc_flag::SHARED_KEYEDMUTEX;
    if desc.Width != mon_w
        || desc.Height != mon_h
        || desc.MipLevels != 1
        || desc.ArraySize != 1
        || desc.SampleDesc.Count > 1
        || desc.Usage != usage::DEFAULT
        || (desc.MiscFlags & required_misc) != required_misc
        || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
    {
        return Err(INVALID);
    }
    Ok(())
}

fn resolve_surface_handle(
    h: HANDLE,
    mon_w: u32,
    mon_h: u32,
) -> Result<(Arc<ResourceCore>, Arc<NtShare>)> {
    if h.is_null() || h == handles::CURRENT_PROCESS || h == handles::CURRENT_THREAD {
        return Err(INVALID_HANDLE);
    }
    if let Some((core, share)) = crate::d3d11::resources::duplication_target(h) {
        validate_d3d11_target(&core, mon_w, mon_h)?;
        return Ok((core, share));
    }
    let Some(obj) = handles::get(h) else {
        return Err(INVALID_HANDLE);
    };
    if obj.type_name() == "D3D11SharedResource" {
        return Err(INVALID);
    }
    if let Some(shared) = obj.as_any().downcast_ref::<share::Shared>() {
        if shared.resource.is_none() {
            return Err(TYPE_MISMATCH);
        }
        if shared.mutex.is_none() || shared.sync.is_none() {
            return Err(INVALID);
        }
        return Err(unsupported(
            "pure KMT shared resource OutputDupl backing without D3D11 Texture2D",
        ));
    }
    Err(TYPE_MISMATCH)
}

unsafe fn create_output_dupl(p: *mut u8) -> Result {
    let _last_error = LastErrorGuard::save();
    // D3DKMT_CREATE_OUTPUTDUPL (x64): 0x30 (48) bytes.
    // +0x00 hAdapter(u32), +0x04 VidPnSourceId(u32), +0x08 KeyedMutexCount(u32),
    // +0x0c RequiredKeyedMutexCount(u32:out), +0x10..+0x28 KeyedMutexs[3](HANDLE),
    // +0x28 Flags(u32), +0x2c pad(4 B).
    packet(p, CREATE_PACKET_SIZE, false)?;
    let h_adapter = read::<u32>(p, 0x00);
    let source_id = read::<u32>(p, 0x04);
    let km_count = read::<u32>(p, 0x08);
    let orig_required = read::<u32>(p, 0x0c);
    let handles_in = [
        read::<HANDLE>(p, 0x10),
        read::<HANDLE>(p, 0x18),
        read::<HANDLE>(p, 0x20),
    ];
    let flags = read::<u32>(p, 0x28);
    let composition_ui_only = (flags & 1) != 0;

    if km_count > OUTPUTDUPL_CREATE_MAX_KEYEDMUTXES {
        return Err(INVALID);
    }

    // Policy / capability gate (desktop non-AppContainer + composition active).
    check_desktop_capture_rights()?;

    let (luid, monitor, mon_w, mon_h) = resolve_create_target(h_adapter, source_id)?;
    let required = required_keyed_mutex_count(monitor.id, composition_ui_only)?;
    let key = (luid, monitor.id);

    // Probe-only query (KeyedMutexCount == 0): validate multiplicity and session
    // capacity without inspecting KeyedMutexs[], then write 4 B at +0x0c.
    if km_count == 0 {
        teardown_stale_luids(luid);
        {
            let state = dupl_state();
            if state.entries.contains_key(&key) {
                return Err(ALREADY_REGISTERED);
            }
            if state.entries.len() >= MAX_ACTIVE_CONTEXTS {
                return Err(INSTANCE_NOT_AVAILABLE);
            }
        }
        packet(p.add(0x0c), 4, true)?;
        write_guest_io_bytes(p.add(0x0c), &required.to_le_bytes()).map_err(|_| INVALID)?;
        return Ok(());
    }

    if km_count < required {
        return Err(INVALID);
    }

    // Resolve and validate all supplied surface handles before taking DUPL lock.
    let mut surfaces = Vec::with_capacity(km_count as usize);
    let mut surface_ids = Vec::with_capacity(km_count as usize);

    for &h in &handles_in[..km_count as usize] {
        let (core, share) = resolve_surface_handle(h, mon_w, mon_h)?;
        let id = SurfaceIdentity {
            core_ptr: Arc::as_ptr(&core) as usize,
            share_ptr: Arc::as_ptr(&share) as usize,
        };
        if surface_ids.iter().any(|&prev| id.conflicts_with(prev)) {
            return Err(INVALID);
        }
        // Open a local keyed-mutex token on every slot to confirm live backing
        // and retain it for producer 0 -> 1 frame and pointer update handoffs.
        let local = Arc::new(share.open_local()?);
        surface_ids.push(id);
        surfaces.push(SurfaceSlot { core, share, local });
    }
    if surfaces.is_empty() {
        return Err(INVALID);
    }

    // Capture the destination's allocation before blocking on the GPU.
    let required_out = p.add(0x0c).cast::<u32>();
    let output = crate::heap::OutputSpan::capture(required_out as usize, 4, |addr, len| {
        guest::valid(addr, len, true)
    }).ok_or(INVALID)?;
    register_exit_teardown_once();
    teardown_stale_luids(luid);

    // Reserve a Pending slot under DUPL lock; never hold DUPL lock across GDI capture,
    // keyed-mutex acquire/release, or GPU texture upload.
    let (reservation_id, software_cursor) = {
        let mut state = dupl_state();
        if state.entries.contains_key(&key) {
            return Err(ALREADY_REGISTERED);
        }
        if state.entries.len() >= MAX_ACTIVE_CONTEXTS {
            return Err(INSTANCE_NOT_AVAILABLE);
        }
        if state.entries.values().any(|entry| entry.aliases(&surface_ids)) {
            return Err(INVALID);
        }
        state.entries.try_reserve(1).map_err(|_| NO_MEMORY)?;
        let id = state.next_reservation_id;
        state.next_reservation_id = state.next_reservation_id.wrapping_add(1);
        state.entries.insert(
            key,
            Entry::Pending(PendingReservation {
                id,
                surfaces: surface_ids,
            }),
        );
        (id, state.software_cursor)
    };
    // Declare PendingGuard before HeldSlot0 so any rollback releases key 0
    // before unreserving the slot.
    let mut pending_guard = PendingGuard::new(key, reservation_id);

    // Capture live guest desktop pixels for this virtual monitor outside DUPL lock.
    let expected_len = (mon_w as usize)
        .checked_mul(mon_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(NO_MEMORY)?;
    let bgra = composite_guest_desktop_bgra(monitor.rect.left, monitor.rect.top, mon_w, mon_h, software_cursor)
        .ok_or(NO_MEMORY)?;
    let initial_cursor = (!software_cursor).then(duplication_cursor).flatten().and_then(|mut cursor| {
        cursor.x = cursor.x.checked_sub(monitor.rect.left)?;
        cursor.y = cursor.y.checked_sub(monitor.rect.top)?;
        if i64::from(cursor.x) >= i64::from(mon_w)
            || i64::from(cursor.y) >= i64::from(mon_h)
            || i64::from(cursor.x) + i64::from(cursor.width) <= 0
            || i64::from(cursor.y) + i64::from(cursor.height) <= 0
        {
            return None;
        }
        Some(cursor)
    });
    if bgra.len() != expected_len {
        return Err(UNSUCCESSFUL);
    }

    // Acquire slot 0 at producer key 0 (non-blocking). Never leak positive wait
    // codes (STATUS_TIMEOUT / STATUS_ABANDONED) as a successful creation.
    let acq = surfaces[0].local.acquire(0, 0);
    if acq != STATUS_SUCCESS {
        return Err(if acq < 0 { acq } else { INVALID });
    }
    let held = HeldSlot0::new(&surfaces[0].local);

    // Upload the first frame into the shared D3D11 Texture2D outside DUPL lock.
    crate::d3d11::resources::upload_duplication_bgra(&surfaces[0].core, &bgra)?;

    // Re-check live adapter identity, monitor geometry, and output writability
    // immediately before activating the context.
    if adapter::current_luid(h_adapter)? != luid {
        return Err(REMOVED);
    }
    let current_mon = resolve_monitor(source_id).map_err(|_| ALREADY_DISCONNECTED)?;
    let (cur_w, cur_h) = monitor_dimensions(&current_mon).map_err(|_| ALREADY_DISCONNECTED)?;
    if current_mon.id != monitor.id || current_mon.rect != monitor.rect || cur_w != mon_w || cur_h != mon_h {
        return Err(ALREADY_DISCONNECTED);
    }
    packet(p.add(0x0c), 4, true)?;

    let present_time = (interrupt_time_100ns() as i64).max(1);
    let dirty_right = i32::try_from(mon_w).map_err(|_| INVALID)?;
    let dirty_bottom = i32::try_from(mon_h).map_err(|_| INVALID)?;

    // Commit Pending -> Active under DUPL lock. If a concurrent Destroy or teardown
    // cancelled our reservation mid-flight, abort cleanly and restore key 0 via Drop.
    {
        let mut state = dupl_state();
        let still_pending = matches!(
            state.entries.get(&key),
            Some(Entry::Pending(p)) if p.id == reservation_id
        );
        if !still_pending || software_cursor != state.software_cursor {
            return Err(ALREADY_DISCONNECTED);
        }
        if adapter::current_luid(h_adapter)? != luid {
            return Err(REMOVED);
        }
        if required_keyed_mutex_count(monitor.id, composition_ui_only)? != required {
            return Err(ALREADY_DISCONNECTED);
        }
        if !output.publish(None, || required_out.write_unaligned(orig_required)) {
            return Err(INVALID);
        }
        // Only publish a ready frame if the consumer can acquire key 1.
        if held.release_to_consumer() != STATUS_SUCCESS {
            return Err(ALREADY_DISCONNECTED);
        }
        let (last_mouse_update_time, pointer_pos, pointer_shape) = match initial_cursor {
            Some(c) => (
                present_time,
                Some(PointerPosition {
                    x: c.x,
                    y: c.y,
                    visible: true,
                }),
                Some(Arc::new(PointerShape {
                    shape_type: POINTER_SHAPE_TYPE_COLOR,
                    width: c.width,
                    height: c.height,
                    pitch: c.width * 4,
                    hot_x: c.hot_x,
                    hot_y: c.hot_y,
                    pixels: c.bgra,
                })),
            ),
            None => (0, None, None),
        };
        state.entries.insert(
            key,
            Entry::Active(Context {
                width: mon_w,
                height: mon_h,
                surfaces,
                current_km_idx: 0,
                frame_info_read: false,
                last_mouse_timestamp: last_mouse_update_time,
                current: FrameSlot {
                    has_desktop_frame: true,
                    last_present_time: present_time,
                    accumulated_frames: 1,
                    dirty_rect: [0, 0, dirty_right, dirty_bottom],
                    last_mouse_update_time,
                    pointer_pos,
                    pointer_shape,
                },
                accumulated: FrameSlot::default(),
            }),
        );
        pending_guard.disarm();
    }

    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateOutputDupl(p: *mut u8) -> NTSTATUS {
    status(create_output_dupl(p))
}

unsafe fn destroy_output_dupl(p: *const u8) -> Result {
    // D3DKMT_DESTROY_OUTPUTDUPL (x64): 0x0c (12) bytes, read-only.
    // +0x00 hAdapter(u32), +0x04 VidPnSourceId(u32), +0x08 bDestroyAllContexts(BOOL).
    packet(p, DESTROY_PACKET_SIZE, false)?;
    let [h_adapter, source_id] = read::<[u32; 2]>(p, 0x00);
    let _destroy_all = read::<i32>(p, 0x08) != 0;

    let (luid, monitor, _, _) = resolve_thunk_target(h_adapter, source_id)?;
    let key = (luid, monitor.id);

    let removed = {
        let mut state = dupl_state();
        state.entries.remove(&key)
    };
    if let Some(Entry::Active(ctx)) = removed {
        ctx.abandon_and_drop();
    }
    // Retail dxgkrnl returns idempotent STATUS_SUCCESS even when no context existed.
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyOutputDupl(p: *const u8) -> NTSTATUS {
    status(destroy_output_dupl(p))
}

unsafe fn get_frame_info(p: *mut u8) -> Result {
    // D3DKMT_OUTPUTDUPL_GET_FRAMEINFO (x64): 0x38 (56) bytes.
    // +0x00 hAdapter(u32), +0x04 VidPnSourceId(u32), +0x08..+0x38 FrameInfo(48 B:out).
    let output = OutputBatch::capture([(p as usize, GET_FRAME_INFO_PACKET_SIZE)]);
    let input = read_packet::<GET_FRAME_INFO_PACKET_SIZE>(p).map_err(|_| INVALID)?;
    let [h_adapter, source_id] = read::<[u32; 2]>(input.as_ptr(), 0x00);
    let (luid, monitor, mon_w, mon_h) = resolve_thunk_target(h_adapter, source_id)?;
    let key = (luid, monitor.id);

    let stale_ctx = {
        let mut state = dupl_state();
        match state.entries.get_mut(&key) {
            Some(Entry::Active(ctx)) if ctx.width == mon_w && ctx.height == mon_h => {
                let out = encode_frame_info(h_adapter, source_id, &ctx.current);
                if !output.is_some_and(|outcome| outcome.publish([&out])) {
                    return Err(INVALID);
                }
                if !ctx.current.is_empty() {
                    ctx.frame_info_read = true;
                }
                return Ok(());
            }
            Some(Entry::Active(_)) => {
                let removed = match state.entries.remove(&key) {
                    Some(Entry::Active(ctx)) => Some(ctx),
                    _ => None,
                };
                removed
            }
            _ => return Err(NOT_FOUND),
        }
    };

    if let Some(ctx) = stale_ctx {
        ctx.abandon_and_drop();
        return Err(NOT_FOUND);
    }
    Err(NOT_FOUND)
}

fn encode_frame_info(h_adapter: u32, source_id: u32, frame: &FrameSlot) -> [u8; GET_FRAME_INFO_PACKET_SIZE] {
    let mut out = [0u8; GET_FRAME_INFO_PACKET_SIZE];
    out[0x00..0x04].copy_from_slice(&h_adapter.to_le_bytes());
    out[0x04..0x08].copy_from_slice(&source_id.to_le_bytes());
    if frame.has_desktop_frame {
        out[0x08..0x10].copy_from_slice(&frame.last_present_time.to_le_bytes());
        out[0x18..0x1c].copy_from_slice(&frame.accumulated_frames.to_le_bytes());
        out[0x30..0x34].copy_from_slice(&(DIRTY_RECT_BYTES as u32).to_le_bytes());
    }
    if let Some(pos) = frame.pointer_pos {
        out[0x10..0x18].copy_from_slice(&frame.last_mouse_update_time.to_le_bytes());
        out[0x24..0x28].copy_from_slice(&pos.x.to_le_bytes());
        out[0x28..0x2c].copy_from_slice(&pos.y.to_le_bytes());
        out[0x2c..0x30].copy_from_slice(&u32::from(pos.visible).to_le_bytes());
    }
    if let Some(shape) = &frame.pointer_shape {
        out[0x34..0x38].copy_from_slice(&(shape.pixels.len() as u32).to_le_bytes());
    }
    out
}

pub unsafe extern "win64" fn NtGdiDdDDIOutputDuplGetFrameInfo(p: *mut u8) -> NTSTATUS {
    status(get_frame_info(p))
}

unsafe fn get_pointer_shape(p: *mut u8) -> Result {
    const SIZE: usize = 0x38;
    let output = OutputBatch::capture([(p as usize, SIZE)]);
    let mut out = read_packet::<SIZE>(p).map_err(|_| INVALID)?;
    let [adapter, source] = read::<[u32; 2]>(out.as_ptr(), 0);
    let supplied = read::<u32>(out.as_ptr(), 8);
    let buffer = read::<*mut u8>(out.as_ptr(), 16);
    let (luid, monitor, width, height) = resolve_thunk_target(adapter, source)?;
    let (shape, stale_ctx) = {
        let mut state = dupl_state();
        match state.entries.get(&(luid, monitor.id)) {
            Some(Entry::Active(ctx)) if ctx.width == width && ctx.height == height => {
                (ctx.current.pointer_shape.clone(), None)
            }
            Some(Entry::Active(_)) => {
                let removed = match state.entries.remove(&(luid, monitor.id)) {
                    Some(Entry::Active(ctx)) => Some(ctx),
                    _ => None,
                };
                (None, removed)
            }
            _ => return Err(NOT_FOUND),
        }
    };
    if let Some(ctx) = stale_ctx {
        ctx.abandon_and_drop();
        return Err(NOT_FOUND);
    }
    let output = output.ok_or(INVALID)?;
    let required = shape.as_ref().map_or(0, |s| s.pixels.len() as u32);
    out[24..28].copy_from_slice(&required.to_le_bytes());
    if supplied < required {
        if !output.publish([&out]) {
            return Err(INVALID);
        }
        return Err(BUFFER_TOO_SMALL);
    }
    if let Some(s) = shape {
        let pair = OutputBatch::capture_after(Some(output), [
            (p as usize, SIZE), (buffer as usize, s.pixels.len()),
        ]).ok_or(INVALID)?;
        let info = [
            s.shape_type,
            s.width,
            s.height,
            s.pitch,
            s.hot_x as u32,
            s.hot_y as u32,
        ];
        write(out.as_mut_ptr(), 28, info);
        return pair.publish([&out, &s.pixels]).then_some(()).ok_or(INVALID);
    }
    output.publish([&out]).then_some(()).ok_or(INVALID)
}

pub unsafe extern "win64" fn NtGdiDdDDIOutputDuplGetPointerShapeData(p: *mut u8) -> NTSTATUS {
    status(get_pointer_shape(p))
}

unsafe fn get_meta_data(p: *mut u8) -> Result {
    // D3DKMT_OUTPUTDUPL_METADATA (x64): 0x20 (32) bytes.
    // +0x00 hAdapter(u32), +0x04 VidPnSourceId(u32), +0x08 Type(i32),
    // +0x0c BufferSizeSupplied(u32), +0x10 pBuffer(*mut u8),
    // +0x18 BufferSizeRequired(u32:out), +0x1c pad(4 B, zeroed on writeback).
    let output = OutputBatch::capture([(p as usize, GET_META_DATA_PACKET_SIZE)]);
    let input = read_packet::<GET_META_DATA_PACKET_SIZE>(p).map_err(|_| INVALID)?;
    let [h_adapter, source_id] = read::<[u32; 2]>(input.as_ptr(), 0x00);
    let meta_type = read::<i32>(input.as_ptr(), 0x08);
    let supplied = read::<u32>(input.as_ptr(), 0x0c);
    let buf_ptr = read::<*mut u8>(input.as_ptr(), 0x10);

    let (luid, monitor, mon_w, mon_h) = resolve_thunk_target(h_adapter, source_id)?;
    let key = (luid, monitor.id);

    let (payload, stale_ctx) = {
        let mut state = dupl_state();
        match state.entries.get(&key) {
            Some(Entry::Active(ctx)) if ctx.width == mon_w && ctx.height == mon_h => {
                match meta_type {
                    META_TYPE_DIRTY_RECTS => {
                        let rect = ctx
                            .current
                            .has_desktop_frame
                            .then_some(ctx.current.dirty_rect);
                        (Some(rect), None)
                    }
                    META_TYPE_MOVE_RECTS => (Some(None), None),
                    _ => return Err(INVALID),
                }
            }
            Some(Entry::Active(_)) => {
                let removed = match state.entries.remove(&key) {
                    Some(Entry::Active(ctx)) => Some(ctx),
                    _ => None,
                };
                (None, removed)
            }
            _ => return Err(NOT_FOUND),
        }
    };

    if let Some(ctx) = stale_ctx {
        ctx.abandon_and_drop();
        return Err(NOT_FOUND);
    }
    let rect_opt = payload.ok_or(NOT_FOUND)?;
    let required: u32 = if rect_opt.is_some() {
        DIRTY_RECT_BYTES as u32
    } else {
        0
    };

    // Retail dxgkrnl writes back the full 32 B struct (restoring pBuffer and zeroing
    // trailing pad) on both STATUS_SUCCESS and STATUS_BUFFER_TOO_SMALL.
    let output = output.ok_or(INVALID)?;

    let mut out_pkt = [0u8; GET_META_DATA_PACKET_SIZE];
    out_pkt[0x00..0x04].copy_from_slice(&h_adapter.to_le_bytes());
    out_pkt[0x04..0x08].copy_from_slice(&source_id.to_le_bytes());
    out_pkt[0x08..0x0c].copy_from_slice(&meta_type.to_le_bytes());
    out_pkt[0x0c..0x10].copy_from_slice(&supplied.to_le_bytes());
    out_pkt[0x10..0x18].copy_from_slice(&(buf_ptr as usize as u64).to_le_bytes());
    out_pkt[0x18..0x1c].copy_from_slice(&required.to_le_bytes());
    // out_pkt[0x1c..0x20] stays zeroed.

    // Never probe or touch pBuffer when BufferSizeRequired == 0 or on BUFFER_TOO_SMALL.
    if required == 0 || supplied < required {
        if !output.publish([&out_pkt]) {
            return Err(INVALID);
        }
        return if required == 0 { Ok(()) } else { Err(BUFFER_TOO_SMALL) };
    }

    let req_len = required as usize;
    let pair = OutputBatch::capture_after(Some(output), [
        (p as usize, GET_META_DATA_PACKET_SIZE), (buf_ptr as usize, req_len),
    ]).ok_or(INVALID)?;
    let rect = rect_opt.ok_or(UNSUCCESSFUL)?;
    let mut rect_bytes = [0u8; DIRTY_RECT_BYTES];
    for (i, coord) in rect.into_iter().enumerate() {
        rect_bytes[i * 4..i * 4 + 4].copy_from_slice(&coord.to_le_bytes());
    }
    pair.publish([&out_pkt, &rect_bytes]).then_some(()).ok_or(INVALID)
}

pub unsafe extern "win64" fn NtGdiDdDDIOutputDuplGetMetaData(p: *mut u8) -> NTSTATUS {
    status(get_meta_data(p))
}

unsafe fn release_frame(p: *mut u8) -> Result {
    // D3DKMT_OUTPUTDUPL_RELEASE_FRAME (x64): 0x0c (12) bytes.
    // +0x00 hAdapter(u32), +0x04 VidPnSourceId(u32), +0x08 NextKeyMutexIdx(u32:out).
    let output = OutputBatch::capture([(p.wrapping_add(8) as usize, 4)]);
    let input = read_packet::<RELEASE_FRAME_PACKET_SIZE>(p).map_err(|_| INVALID)?;
    let [h_adapter, source_id] = read::<[u32; 2]>(input.as_ptr(), 0x00);
    let (luid, monitor, mon_w, mon_h) = resolve_thunk_target(h_adapter, source_id)?;
    let key = (luid, monitor.id);

    let stale_ctx = {
        let mut state = dupl_state();
        match state.entries.get_mut(&key) {
            Some(Entry::Active(ctx)) if ctx.width == mon_w && ctx.height == mon_h => {
                let next_idx = if ctx.current.has_desktop_frame {
                    (ctx.current_km_idx + 1) % ctx.surfaces.len() as u32
                } else {
                    ctx.current_km_idx
                };
                if !output.is_some_and(|out| out.publish([&next_idx.to_le_bytes()])) {
                    return Err(INVALID);
                }
                ctx.current_km_idx = next_idx;
                ctx.frame_info_read = false;
                ctx.current = std::mem::take(&mut ctx.accumulated);
                if !ctx.current.is_empty() {
                    let local = &ctx.surfaces[ctx.current_km_idx as usize].local;
                    if local.acquire(0, 0) == STATUS_SUCCESS {
                        let _ = local.release(1);
                    }
                }
                return Ok(());
            }
            Some(Entry::Active(_)) => {
                let removed = match state.entries.remove(&key) {
                    Some(Entry::Active(ctx)) => Some(ctx),
                    _ => None,
                };
                removed
            }
            _ => return Err(NOT_FOUND),
        }
    };

    if let Some(ctx) = stale_ctx {
        ctx.abandon_and_drop();
    }
    Err(NOT_FOUND)
}

pub unsafe extern "win64" fn NtGdiDdDDIOutputDuplReleaseFrame(p: *mut u8) -> NTSTATUS {
    status(release_frame(p))
}

pub unsafe extern "win64" fn NtHWCursorUpdatePointer(
    pos: *const u8,
    shape: *const u8,
) -> NTSTATUS {
    status(hwcursor::update_pointer(pos, shape))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d11::com::{com_query, com_release};
    use crate::d3d11::types::{
        bind_flag, cpu_access, driver_type, dxgi_shared_resource, map_type, D3D11_MAPPED_SUBRESOURCE,
        D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, DXGI_SAMPLE_DESC,
        IID_IDXGIResource1,
    };
    use crate::d3d11::D3D11CreateDevice;
    use crate::kernel32::memory::{
        self, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW};
    use crate::misc::gdi32;
    use crate::misc::win32u::keyed_mutex::{
        NtGdiDdDDICreateKeyedMutex2, NtGdiDdDDIDestroyKeyedMutex,
    };
    use crate::misc::win32u::ObjectAttributes;
    use crate::types::{HRESULT, HWND, LPCWSTR, TRUE};
    use crate::user32::{class, window, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::thread;

    fn active_context_count(luid: u64, monitor_id: u32) -> u32 {
        u32::from(matches!(dupl_state().entries.get(&(luid, monitor_id)), Some(Entry::Active(_))))
    }

    const ABANDONED: NTSTATUS = 0x0000_0080;
    pub(super) const TIMEOUT: NTSTATUS = 0x0000_0102;
    pub(super) const PAGE_STRIDE: usize = 0x4000;
    const PATCOPY: u32 = 0x00F0_0021;

    pub(super) struct DuplTestGuard {
        _serial: MutexGuard<'static, ()>,
    }

    impl DuplTestGuard {
        pub(super) fn new() -> Self {
            let serial = crate::user32::TEST_SERIAL
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            teardown_all();
            Self { _serial: serial }
        }
    }

    impl Drop for DuplTestGuard {
        fn drop(&mut self) {
            teardown_all();
        }
    }

    struct TestWindow(HWND);

    impl TestWindow {
        unsafe fn new(x: i32, y: i32, w: i32, h: i32, colorref: u32) -> Self {
            let name = crate::strings::to_wide_z("Dupl384TestWin");
            if class::find(&class::ClassName::Name("Dupl384TestWin".into())).is_none() {
                let mut wc: class::WNDCLASS = std::mem::zeroed();
                wc.class_name = name.as_ptr() as usize;
                wc.wndproc = WNDPROC_HANDLE_DEF_WINDOW_W;
                assert_ne!(class::RegisterClassW(&wc), 0);
            }
            let hwnd_raw = window::CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                ws::POPUP | ws::VISIBLE,
                x,
                y,
                w,
                h,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            ) as usize;
            assert_ne!(hwnd_raw, 0);
            let hdc = window::GetWindowDC(hwnd_raw as HWND);
            assert_ne!(hdc, 0);
            let brush = gdi32::CreateSolidBrush(colorref);
            assert_ne!(brush, 0);
            let old = gdi32::SelectObject(hdc, brush);
            assert_ne!(gdi32::PatBlt(hdc, 0, 0, w, h, PATCOPY), FALSE);
            let _ = gdi32::SelectObject(hdc, old);
            let _ = gdi32::DeleteObject(brush);
            let _ = window::ReleaseDC(hwnd_raw as HWND, hdc);
            Self(hwnd_raw as HWND)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = window::DestroyWindow(self.0);
            }
        }
    }

    unsafe fn vtbl_slot(obj: *mut c_void, slot: usize) -> usize {
        let vt = *(obj as *const *const usize);
        *vt.add(slot)
    }

    pub(super) unsafe fn open_adapter() -> Option<(u32, u64)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(
            adapter::open_from_luid(pkt.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        Some((pkt[2], luid))
    }

    pub(super) unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h_adapter).cast()),
            STATUS_SUCCESS
        );
    }

    pub(super) unsafe fn create_d3d11_pair() -> Option<(*mut c_void, *mut c_void)> {
        let mut dev: *mut c_void = null_mut();
        let mut ctx: *mut c_void = null_mut();
        let hr = D3D11CreateDevice(
            null_mut(),
            driver_type::HARDWARE,
            null_mut(),
            0,
            null(),
            0,
            D3D11_SDK_VERSION,
            &mut dev,
            null_mut(),
            &mut ctx,
        );
        if hr != S_OK {
            return None;
        }
        Some((dev, ctx))
    }

    pub(super) unsafe fn create_shared_tex2d(
        dev: *mut c_void,
        width: u32,
        height: u32,
        format: u32,
        misc_flags: u32,
    ) -> (*mut c_void, HANDLE) {
        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void,
            *const D3D11_TEXTURE2D_DESC,
            *const D3D11_SUBRESOURCE_DATA,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));

        let td = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flags,
        };
        let mut tex: *mut c_void = null_mut();
        assert_eq!(create_tex2d(dev, &td, null(), &mut tex), S_OK);
        assert!(!tex.is_null());

        let h = create_shared_handle_for_tex(tex);
        (tex, h)
    }

    unsafe fn create_shared_handle_for_tex(tex: *mut c_void) -> HANDLE {
        let mut res1: *mut c_void = null_mut();
        assert_eq!(com_query(tex, &IID_IDXGIResource1, &mut res1), S_OK);
        assert!(!res1.is_null());
        let create_shared: unsafe extern "win64" fn(
            *mut c_void,
            *const c_void,
            u32,
            LPCWSTR,
            *mut HANDLE,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(res1, 13));
        let mut h: HANDLE = null_mut();
        assert_eq!(
            create_shared(
                res1,
                null(),
                dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                null(),
                &mut h,
            ),
            S_OK
        );
        assert!(!h.is_null());
        com_release(res1);
        h
    }

    unsafe fn read_tex2d_pixel_bgra(
        dev: *mut c_void,
        ctx: *mut c_void,
        tex: *mut c_void,
        width: u32,
        height: u32,
        px_x: u32,
        px_y: u32,
    ) -> [u8; 4] {
        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void,
            *const D3D11_TEXTURE2D_DESC,
            *const D3D11_SUBRESOURCE_DATA,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let map_fn: unsafe extern "win64" fn(
            *mut c_void,
            *mut c_void,
            u32,
            u32,
            u32,
            *mut D3D11_MAPPED_SUBRESOURCE,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));

        let stg_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
        };
        let mut stg: *mut c_void = null_mut();
        assert_eq!(create_tex2d(dev, &stg_desc, null(), &mut stg), S_OK);
        copy_res(ctx, stg, tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: null_mut(),
            RowPitch: 0,
            DepthPitch: 0,
        };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let row = (mapped.pData as *const u8).add((px_y as usize) * (mapped.RowPitch as usize));
        let bgra = row.add((px_x as usize) * 4).cast::<[u8; 4]>().read_unaligned();
        unmap_fn(ctx, stg, 0);
        com_release(stg);
        bgra
    }

    pub(super) unsafe fn fill_create_packet(
        p: *mut u8,
        h_adapter: u32,
        source_id: u32,
        km_count: u32,
        required_in: u32,
        handles_in: [HANDLE; 3],
        flags: u32,
    ) {
        write(p, 0x00, h_adapter);
        write(p, 0x04, source_id);
        write(p, 0x08, km_count);
        write(p, 0x0c, required_in);
        write(p, 0x10, handles_in[0]);
        write(p, 0x18, handles_in[1]);
        write(p, 0x20, handles_in[2]);
        write(p, 0x28, flags);
    }

    #[test]
    fn output_dupl_packet_guards_asymmetry_and_pending_limits() {
        let _guard = DuplTestGuard::new();
        unsafe {
            // 1. Null and low packet pointers fail with STATUS_INVALID_PARAMETER.
            assert_eq!(NtGdiDdDDICreateOutputDupl(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIDestroyOutputDupl(null()), INVALID);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(null_mut()), INVALID);

            // 2. 16 KiB guard-page and protection boundaries.
            let pages = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard_page = pages.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    guard_page.cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            assert_eq!(
                NtGdiDdDDICreateOutputDupl(pages.add(PAGE_STRIDE - CREATE_PACKET_SIZE + 1)),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(pages.add(PAGE_STRIDE - DESTROY_PACKET_SIZE + 1)),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIOutputDuplGetFrameInfo(
                    pages.add(PAGE_STRIDE - GET_FRAME_INFO_PACKET_SIZE + 1)
                ),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIOutputDuplGetMetaData(
                    pages.add(PAGE_STRIDE - GET_META_DATA_PACKET_SIZE + 1)
                ),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIOutputDuplReleaseFrame(
                    pages.add(PAGE_STRIDE - RELEASE_FRAME_PACKET_SIZE + 1)
                ),
                INVALID
            );

            // 3. Retail adapter asymmetry: invalid hAdapter -> INVALID on Create, NOT_FOUND on thunks.
            let mut create_raw = [0x5au8; CREATE_PACKET_SIZE + 2];
            let cp = create_raw.as_mut_ptr().add(1);
            fill_create_packet(cp, 0xdead_beef, 0, 0, 0x7777_7777, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            assert_eq!(read::<u32>(cp, 0x0c), 0x7777_7777);

            let destroy_bad = [0xdead_beefu32, 0, 0];
            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(destroy_bad.as_ptr().cast()),
                NOT_FOUND
            );
            let mut fi_bad = [0u8; GET_FRAME_INFO_PACKET_SIZE];
            write(fi_bad.as_mut_ptr(), 0, [0xdead_beefu32, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fi_bad.as_mut_ptr()), NOT_FOUND);
            let mut meta_bad = [0u8; GET_META_DATA_PACKET_SIZE];
            write(meta_bad.as_mut_ptr(), 0, [0xdead_beefu32, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(meta_bad.as_mut_ptr()), NOT_FOUND);
            let mut rel_bad = [0xdead_beefu32, 0, 0x1234_5678];
            assert_eq!(
                NtGdiDdDDIOutputDuplReleaseFrame(rel_bad.as_mut_ptr().cast()),
                NOT_FOUND
            );
            assert_eq!(rel_bad[2], 0x1234_5678);

            let Some((h_adapter, luid)) = open_adapter() else {
                assert_ne!(memory::VirtualFree(pages.cast(), 0, MEM_RELEASE), 0);
                return;
            };
            let mon_list = monitors();
            assert!(!mon_list.is_empty());
            let mon0 = &mon_list[0];

            // 4. KeyedMutexCount > 3 -> INVALID; out-of-range VidPnSourceId -> INVALID_SOURCE.
            fill_create_packet(cp, h_adapter, 0, 4, 0x1111_2222, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            fill_create_packet(
                cp,
                h_adapter,
                mon_list.len() as u32 + 2,
                0,
                0x1111_2222,
                [null_mut(); 3],
                0,
            );
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID_SOURCE);

            // 5. Probe (KeyedMutexCount == 0) writes ONLY +0x0c (4 B) and preserves padding.
            fill_create_packet(
                cp,
                h_adapter,
                0,
                0,
                0xdead_cafe,
                [0x1234usize as HANDLE; 3],
                0x8000_0001, // bit 0 CompositionUiCaptureOnly + ignored reserved bit 31
            );
            write(cp, 0x2c, 0xa5a5_5a5au32);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(cp, 0x0c), 1);
            assert_eq!(read::<u32>(cp, 0x2c), 0xa5a5_5a5a);
            assert_eq!((create_raw[0], create_raw[CREATE_PACKET_SIZE + 1]), (0x5a, 0x5a));

            // 6. PAGE_READONLY packet: Create probe rejects without mutating, Destroy succeeds.
            let ro_create = pages.add(PAGE_STRIDE - CREATE_PACKET_SIZE);
            fill_create_packet(ro_create, h_adapter, 0, 0, 0x3333_3333, [null_mut(); 3], 0);
            let ro_destroy = pages.add(0x100);
            write(ro_destroy, 0, [h_adapter, 0, 0]);
            assert_ne!(
                memory::VirtualProtect(pages.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDICreateOutputDupl(ro_create), INVALID);
            // Idempotent Destroy on read-only packet succeeds even when no context exists.
            assert_eq!(NtGdiDdDDIDestroyOutputDupl(ro_destroy), STATUS_SUCCESS);

            // 7. Pending reservation blocks duplicate Create / probe, hides from thunks,
            //    and is cancelled cleanly by Destroy.
            {
                let mut st = dupl_state();
                st.entries.insert(
                    (luid, mon0.id),
                    Entry::Pending(PendingReservation {
                        id: 999,
                        surfaces: vec![SurfaceIdentity {
                            core_ptr: 0x1000,
                            share_ptr: 0x2000,
                        }],
                    }),
                );
            }
            assert_eq!(active_context_count(luid, mon0.id), 0);
            fill_create_packet(cp, h_adapter, 0, 0, 0, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), ALREADY_REGISTERED);
            write(fi_bad.as_mut_ptr(), 0, [h_adapter, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fi_bad.as_mut_ptr()), NOT_FOUND);
            assert_eq!(NtGdiDdDDIDestroyOutputDupl(ro_destroy), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(cp, 0x0c), 1);

            // 8. Session application limit (MAX_ACTIVE_CONTEXTS = 4) -> INSTANCE_NOT_AVAILABLE.
            {
                let mut st = dupl_state();
                for i in 0..MAX_ACTIVE_CONTEXTS {
                    st.entries.insert(
                        (luid, 0x9000_0000 + i as u32),
                        Entry::Pending(PendingReservation {
                            id: 100 + i as u64,
                            surfaces: Vec::new(),
                        }),
                    );
                }
            }
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INSTANCE_NOT_AVAILABLE);
            let removed = drain_matching(&mut dupl_state(), |&(id, _)| id == luid);
            abandon_contexts(removed);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), STATUS_SUCCESS);

            // 9. Exclusive VidPn owner -> CompositionUiCaptureOnly returns CANT_ACCESS_ACTIVE_VIDPN,
            //    and probe reports RequiredKeyedMutexCount = 3.
            let mut dev_pkt = [0u8; 64];
            write(dev_pkt.as_mut_ptr(), 0, h_adapter);
            assert_eq!(NtGdiDdDDICreateDevice(dev_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let kmt_dev = read::<u32>(dev_pkt.as_ptr(), 12);
            let excl_mode = 2u32;
            let src0 = 0u32;
            let mut owner_pkt = [0u8; 32];
            write(owner_pkt.as_mut_ptr(), 0, kmt_dev);
            write(owner_pkt.as_mut_ptr(), 8, &excl_mode as *const u32);
            write(owner_pkt.as_mut_ptr(), 16, &src0 as *const u32);
            write(owner_pkt.as_mut_ptr(), 24, 1u32);
            assert_eq!(NtGdiDdDDISetVidPnSourceOwner(owner_pkt.as_ptr()), STATUS_SUCCESS);

            fill_create_packet(cp, h_adapter, 0, 0, 0, [null_mut(); 3], 1);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), CANT_ACCESS_ACTIVE_VIDPN);
            fill_create_packet(cp, h_adapter, 0, 0, 0, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(cp, 0x0c), 3);
            // Count 1 < required 3 under exclusive owner -> INVALID.
            fill_create_packet(cp, h_adapter, 0, 1, 0, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);

            assert_eq!(
                NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(kmt_dev).cast()),
                STATUS_SUCCESS
            );
            close_adapter(h_adapter);
            assert_ne!(memory::VirtualFree(pages.cast(), 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn output_dupl_first_frame_handoff_pixels_metadata_release_and_abandon() {
        let _guard = DuplTestGuard::new();
        unsafe {
            let Some((h_adapter, luid)) = open_adapter() else {
                return;
            };
            let Some((d3d_dev, d3d_ctx)) = create_d3d11_pair() else {
                close_adapter(h_adapter);
                return;
            };
            let mon = monitors()[0].clone();
            let mon_w = mon.rect.width() as u32;
            let mon_h = mon.rect.height() as u32;

            // Paint a live guest top-level window inside monitor 0's virtual rect.
            // COLORREF 0x0034_5678 = (R=0x78, G=0x56, B=0x34) -> BGRA [0x34, 0x56, 0x78, 0xff].
            let _win = TestWindow::new(mon.rect.left + 4, mon.rect.top + 4, 32, 32, 0x0034_5678);

            let keyed_misc = misc_flag::SHARED_NTHANDLE | misc_flag::SHARED_KEYEDMUTEX;
            let (tex0, h0) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);
            let (tex1, h1) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);
            let h0_alias = create_shared_handle_for_tex(tex0);
            let (tex_nokey, h_nokey) = create_shared_tex2d(
                d3d_dev,
                mon_w,
                mon_h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                misc_flag::SHARED_NTHANDLE | misc_flag::SHARED,
            );
            let (tex_rgba, h_rgba) = create_shared_tex2d(d3d_dev, mon_w, mon_h, 28, keyed_misc);
            let (tex_wrong_dim, h_wrong_dim) = create_shared_tex2d(
                d3d_dev,
                mon_w + 1,
                mon_h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                keyed_misc,
            );

            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            // Build a pure KMT 3-object NT share (resource + keyed mutex + sync) and verify rejection.
            let mut kmt_dev_pkt = [0u8; 64];
            write(kmt_dev_pkt.as_mut_ptr(), 0, h_adapter);
            assert_eq!(NtGdiDdDDICreateDevice(kmt_dev_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let kmt_dev = read::<u32>(kmt_dev_pkt.as_ptr(), 12);
            let kmt_page = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            let standard = [1u64, PAGE_STRIDE as u64, 0];
            let mut alloc_info = [0u8; 96];
            write(alloc_info.as_mut_ptr(), 8, kmt_page);
            let mut alloc_pkt = [0u8; 72];
            write(alloc_pkt.as_mut_ptr(), 0, kmt_dev);
            write(alloc_pkt.as_mut_ptr(), 32, standard.as_ptr());
            write(alloc_pkt.as_mut_ptr(), 44, 1u32);
            write(alloc_pkt.as_mut_ptr(), 48, alloc_info.as_mut_ptr());
            write(alloc_pkt.as_mut_ptr(), 56, 0x10020u32 | 1 | 2 | 0x40);
            assert_eq!(NtGdiDdDDICreateAllocation2(alloc_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let kmt_res = read::<u32>(alloc_pkt.as_ptr(), 4);
            let mut km_pkt = [0u8; 32];
            write(km_pkt.as_mut_ptr(), 0, 0u64);
            write(km_pkt.as_mut_ptr(), 28, 1u32); // NtSecuritySharing
            assert_eq!(NtGdiDdDDICreateKeyedMutex2(km_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let kmt_km = read::<u32>(km_pkt.as_ptr(), 12);
            let mut sync_pkt = [0u8; 96];
            write(sync_pkt.as_mut_ptr(), 0, kmt_dev);
            write(sync_pkt.as_mut_ptr(), 8, 5u32); // MONITORED_FENCE
            write(sync_pkt.as_mut_ptr(), 12, 3u32); // Shared | NtSecuritySharing
            assert_eq!(
                NtGdiDdDDICreateSynchronizationObject2(sync_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let kmt_sync = read::<u32>(sync_pkt.as_ptr(), 88);
            let mut h_kmt_pure: HANDLE = null_mut();
            let kmt_objs = [kmt_res, kmt_km, kmt_sync];
            assert_eq!(
                NtGdiDdDDIShareObjects(
                    3,
                    kmt_objs.as_ptr(),
                    null::<ObjectAttributes>(),
                    0x1000_0000,
                    &mut h_kmt_pure,
                ),
                STATUS_SUCCESS
            );

            // Negative surface handle & slot aliasing checks.
            let mut create_raw = [0x6bu8; CREATE_PACKET_SIZE + 2];
            let cp = create_raw.as_mut_ptr().add(1);
            fill_create_packet(cp, h_adapter, 0, 1, 0, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID_HANDLE);
            fill_create_packet(
                cp,
                h_adapter,
                0,
                1,
                0,
                [handles::CURRENT_PROCESS, null_mut(), null_mut()],
                0,
            );
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID_HANDLE);
            fill_create_packet(cp, h_adapter, 0, 1, 0, [ev, null_mut(), null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), TYPE_MISMATCH);
            fill_create_packet(cp, h_adapter, 0, 1, 0, [h_nokey, null_mut(), null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            fill_create_packet(cp, h_adapter, 0, 1, 0, [h_rgba, null_mut(), null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            fill_create_packet(cp, h_adapter, 0, 1, 0, [h_wrong_dim, null_mut(), null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            fill_create_packet(cp, h_adapter, 0, 1, 0, [h_kmt_pure, null_mut(), null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), UNSUPPORTED);
            // Same handle twice and two distinct NT handles aliasing the same Texture2D.
            fill_create_packet(cp, h_adapter, 0, 2, 0, [h0, h0, null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            fill_create_packet(cp, h_adapter, 0, 2, 0, [h0, h0_alias, null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);

            // Consumer LocalKeys for slot 0 and slot 1.
            let (_, share0) = crate::d3d11::resources::duplication_target(h0).unwrap();
            let (_, share1) = crate::d3d11::resources::duplication_target(h1).unwrap();
            let consumer0 = share0.open_local().unwrap();
            let consumer1 = share1.open_local().unwrap();

            // Busy slot 0 (already held at key 0) fails cleanly without abandoning or registering.
            assert_eq!(consumer0.acquire(0, 0), STATUS_SUCCESS);
            fill_create_packet(cp, h_adapter, 0, 2, 0x4242_4242, [h0, h1, null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), INVALID);
            assert_eq!(active_context_count(luid, mon.id), 0);
            assert_eq!(consumer0.release(0), STATUS_SUCCESS);

            // Real 2-slot CreateOutputDupl preserves LastError and +0x0c, publishes first frame.
            teb::set_last_error(0x3841);
            fill_create_packet(cp, h_adapter, 0, 2, 0x4242_4242, [h0, h1, null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x3841);
            assert_eq!(read::<u32>(cp, 0x0c), 0x4242_4242);
            assert_eq!(active_context_count(luid, mon.id), 1);

            // Duplicate Create and probe both fail with ALREADY_REGISTERED.
            fill_create_packet(cp, h_adapter, 0, 0, 0, [null_mut(); 3], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp), ALREADY_REGISTERED);

            // Consumer acquires key 1 on slot 0 and reads real guest desktop pixels.
            assert_eq!(consumer0.acquire(1, 0), STATUS_SUCCESS);
            let px = read_tex2d_pixel_bgra(d3d_dev, d3d_ctx, tex0, mon_w, mon_h, 8, 8);
            assert_eq!(px, [0x34, 0x56, 0x78, 0xff]);

            // GetFrameInfo reports real QPC timestamp, 1 accumulated frame, 16 B metadata.
            let mut fi_raw = [0x77u8; GET_FRAME_INFO_PACKET_SIZE + 2];
            let fp = fi_raw.as_mut_ptr().add(1);
            write(fp, 0x00, [h_adapter, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp), STATUS_SUCCESS);
            assert_eq!((fi_raw[0], fi_raw[GET_FRAME_INFO_PACKET_SIZE + 1]), (0x77, 0x77));
            assert!(read::<i64>(fp, 0x08) > 0);
            assert_eq!(read::<i64>(fp, 0x10), 0);
            assert_eq!(read::<u32>(fp, 0x18), 1);
            assert_eq!(read::<i32>(fp, 0x1c), 0);
            assert_eq!(read::<i32>(fp, 0x20), 0);
            assert_eq!(read::<[i32; 3]>(fp, 0x24), [0, 0, 0]);
            assert_eq!(read::<u32>(fp, 0x30), DIRTY_RECT_BYTES as u32);
            assert_eq!(read::<u32>(fp, 0x34), 0);

            // GetMetaData: invalid type, two-call probe for DIRTY_RECTS, overlap guard, MOVE_RECTS.
            let mut meta_raw = [0x88u8; GET_META_DATA_PACKET_SIZE + 2];
            let mp = meta_raw.as_mut_ptr().add(1);
            write(mp, 0x00, [h_adapter, 0]);
            write(mp, 0x08, 2i32);
            write(mp, 0x0c, 64u32);
            write(mp, 0x10, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), INVALID);

            // Undersized DIRTY_RECTS with NULL pBuffer returns BUFFER_TOO_SMALL + 16 B required.
            write(mp, 0x08, META_TYPE_DIRTY_RECTS);
            write(mp, 0x0c, 8u32);
            write(mp, 0x10, null_mut::<u8>());
            write(mp, 0x18, 0xdead_beefu32);
            write(mp, 0x1c, 0xfeed_faceu32);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), BUFFER_TOO_SMALL);
            assert_eq!(read::<u32>(mp, 0x18), DIRTY_RECT_BYTES as u32);
            assert_eq!(read::<u32>(mp, 0x1c), 0);

            // Overlapping pBuffer rejected.
            write(mp, 0x0c, 16u32);
            write(mp, 0x10, mp);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), INVALID);

            // Full unaligned DIRTY_RECTS copy.
            let mut rect_raw = [0x99u8; DIRTY_RECT_BYTES + 2];
            let rp = rect_raw.as_mut_ptr().add(1);
            write(mp, 0x0c, DIRTY_RECT_BYTES as u32);
            write(mp, 0x10, rp);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp, 0x18), DIRTY_RECT_BYTES as u32);
            assert_eq!(read::<[i32; 4]>(rp, 0), [0, 0, mon_w as i32, mon_h as i32]);
            assert_eq!((rect_raw[0], rect_raw[DIRTY_RECT_BYTES + 1]), (0x99, 0x99));

            // MOVE_RECTS returns 0 bytes required without probing NULL pBuffer.
            write(mp, 0x08, META_TYPE_MOVE_RECTS);
            write(mp, 0x0c, 0u32);
            write(mp, 0x10, null_mut::<u8>());
            write(mp, 0x18, 0xffff_ffffu32);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp, 0x18), 0);

            // Read-only packets on active context fail with INVALID without consuming the frame.
            let ro_page = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!ro_page.is_null());
            write(ro_page, 0x00, [h_adapter, 0]);
            let ro_meta = ro_page.add(0x100);
            write(ro_meta, 0x00, [h_adapter, 0]);
            write(ro_meta, 0x08, META_TYPE_DIRTY_RECTS);
            write(ro_meta, 0x0c, 0u32);
            write(ro_meta, 0x10, null_mut::<u8>());
            let ro_rel = ro_page.add(0x200);
            write(ro_rel, 0x00, [h_adapter, 0, 0x1111_1111]);
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(ro_page), INVALID);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(ro_meta), INVALID);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(ro_rel), INVALID);
            assert_ne!(memory::VirtualFree(ro_page.cast(), 0, MEM_RELEASE), 0);

            // Consumer releases slot 0 back to key 0, then calls ReleaseFrame -> advances to slot 1.
            assert_eq!(consumer0.release(0), STATUS_SUCCESS);
            let mut rel_raw = [0x55u8; RELEASE_FRAME_PACKET_SIZE + 2];
            let rlp = rel_raw.as_mut_ptr().add(1);
            write(rlp, 0x00, [h_adapter, 0, 0xaaaa_aaaa]);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(rlp, 0x08), 1);
            assert_eq!((rel_raw[0], rel_raw[RELEASE_FRAME_PACKET_SIZE + 1]), (0x55, 0x55));

            // Post-ReleaseFrame: no fabricated second frame, metadata size is 0, index stays 1.
            assert_eq!(consumer1.acquire(1, 0), TIMEOUT);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp), STATUS_SUCCESS);
            assert_eq!(read::<i64>(fp, 0x08), 0);
            assert_eq!(read::<u32>(fp, 0x18), 0);
            assert_eq!(read::<u32>(fp, 0x30), 0);
            write(mp, 0x08, META_TYPE_DIRTY_RECTS);
            write(mp, 0x0c, 0u32);
            write(mp, 0x10, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp, 0x18), 0);
            write(rlp, 0x08, 0xbbbb_bbbbu32);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(rlp, 0x08), 1);

            // DestroyOutputDupl abandons all registered keyed mutexes and wakes blocked waiters.
            let waiter_key = share1.open_local().unwrap();
            let waiter = thread::spawn(move || waiter_key.acquire(1, 5_000));
            let destroy_pkt = [h_adapter, 0, 0];
            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(destroy_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(waiter.join().unwrap(), ABANDONED);
            assert_eq!(consumer0.acquire(0, 0), ABANDONED);
            assert_eq!(consumer1.acquire(0, 0), ABANDONED);
            assert_eq!(active_context_count(luid, mon.id), 0);

            // Destroy is idempotent; thunks now return NOT_FOUND.
            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(destroy_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp), NOT_FOUND);
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp), NOT_FOUND);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp), NOT_FOUND);

            // Cleanup all handles and D3D11/KMT resources.
            assert_ne!(CloseHandle(h_kmt_pure), FALSE);
            assert_eq!(
                NtGdiDdDDIDestroyKeyedMutex(std::ptr::addr_of!(kmt_km).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(kmt_dev).cast()),
                STATUS_SUCCESS
            );
            assert_ne!(memory::VirtualFree(kmt_page.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(CloseHandle(ev), FALSE);
            for h in [h0, h1, h0_alias, h_nokey, h_rgba, h_wrong_dim] {
                assert_ne!(CloseHandle(h), FALSE);
            }
            for tex in [tex0, tex1, tex_nokey, tex_rgba, tex_wrong_dim] {
                com_release(tex);
            }
            com_release(d3d_ctx);
            com_release(d3d_dev);
            close_adapter(h_adapter);
        }
    }
}
