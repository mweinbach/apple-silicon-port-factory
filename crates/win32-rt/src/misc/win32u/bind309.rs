//! Guest-local CompositionSurface binding syscalls (`win32u::bind309`).
//!
//! # Implemented exports (7 `win32u.dll` syscalls)
//! - `NtBindCompositionSurface(surface: HANDLE, keep_history: u32, window_flag: u32, buffer_flag: u32, buffer_info: *const u8, out_binding_id: *mut u64) -> NTSTATUS`
//! - `NtUnBindCompositionSurface(surface: HANDLE, keep_history: u32) -> NTSTATUS`
//! - `NtQueryCompositionSurfaceBinding(surface: HANDLE, binding_id: *const u64, out_buffer_info: *mut u8) -> NTSTATUS`
//! - `NtSetCompositionSurfaceAnalogExclusive(surface: HANDLE, analog_exclusive: BOOL) -> NTSTATUS` (in `stats`)
//! - `NtSetCompositionSurfaceStatistics(surface: HANDLE, binding_id: *const u64, stats: *const u8) -> NTSTATUS` (in `stats`)
//! - `NtQueryCompositionSurfaceStatistics(surface: HANDLE, out_stats: *mut u8) -> NTSTATUS` (in `stats`)
//! - `NtSetCompositionSurfaceBufferUsage(surface: HANDLE, binding_id: *const u64, usage: u32, usage_flag: BOOL, usage_value: u32) -> NTSTATUS` (in `stats`)
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `dxgkrnl.sys`
//! (SHA-256 `661f4cfe5faeb04db2332a7b72c6473f83d523866f9b6588d56f51453777ecfb`,
//! `ImageBase 0x1c0000000`) for non-DWM processes:
//! - `NtBindCompositionSurface` (`0x1eac0..0x1ef9a`, SEH scopes `0x1eb63..0x1ebd7`
//!   and `0x1edbd..0x1ede5`):
//!   - 6 user-mode arguments `(hSurface, keep_history, window_flag, buffer_flag,
//!     const CSM_BUFFER_INFO* [0x520 bytes], uint64_t* out_binding_id)`.
//!   - Captures `0x520`-byte `CSM_BUFFER_INFO` and zeroes `*out_binding_id` before
//!     surface mutation (`0x1eb52..0x1ebcf`). Final writeout (`0x1edb4..0x1ede7`)
//!     always enforces `out_binding_id == NULL -> STATUS_INVALID_PARAMETER` and
//!     unwritable `out_binding_id -> STATUS_ACCESS_VIOLATION` overriding earlier
//!     status, writing `0` on failure and the new monotonic `binding_id` on success.
//!   - Resolves `hSurface` via `CompositionSurfaceObject::ResolveHandle` (`0x1f270`)
//!     requiring `COMPOSITIONOBJECT_WRITE` (`0x2`); subtype mismatch yields
//!     `STATUS_OBJECT_TYPE_MISMATCH`.
//!   - Checks `CCompositionSurface::GetActiveBuffer` (`0x1ec90 -> 0x1d434`); an
//!     existing active binding fails with `0xC0000510` before buffer validation.
//!   - Validates `CSM_BUFFER_INFO` (`CFlipExBuffer::Create` `0x1d454`,
//!     `ValidateAttributes` `0x1d52c`/`0x1d6d8`, `CCompositionBuffer::Initialize`
//!     `0x1d9d0`, `CFlipExBuffer::Initialize` `0x1d6f8`,
//!     `CBufferRealization::Create` `0x1d8bc`, `Initialize` `0x1dad4`):
//!     - `+0x000` `buffer_type` must be `2` (legacy type `1` reaches `0x1db01` and
//!       always fails with `STATUS_INVALID_PARAMETER`; other values fail at `0x1eef6`).
//!     - `+0x010..+0x0a0` (`0x90` bytes) `CSM_BUFFER_ATTRIBUTES`:
//!       - `+0x010` (`attrs+0x00`) `alpha_mode` in `{0, 1, 3}` (`0x1d6d8`).
//!       - `+0x020` (`attrs+0x10`) `<= 2` (`0x1d543`).
//!       - `+0x098` (`attrs+0x88`) `flags`: if `(flags & 0x10) != 0`, `+0x054`
//!         (`attrs+0x44`) must be in `1..=4` (`0x1d54a..0x1d567`); bit `0x40` is
//!         cleared unless `(flags & 0xD0) == 0xD0` on non-DWM paths (`0x1da68..0x1dacc`).
//!     - `+0x0a0` `realization_type` in `2..=4` (`0x1d485..0x1d492`, `0x1db01..0x1db0a`).
//!     - `+0x0a4` `realization_count` in `1..=31` (`0x1d494..0x1d49c`).
//!     - `+0x0a8` `entry[0].hResource`: `NULL` fails with `STATUS_INVALID_PARAMETER`
//!       (`0x1d906..0x1d913`); non-null resolves against `DxgkSharedResource`
//!       (`0x1db11..0x1db3b`, access `0xf0000`) and is retained by kernel refcount.
//!   - When `keep_history == 0` (`0x1ed0d -> 0x1ef26`), removes any existing inactive
//!     buffers (`0x1cfd4`) before `CCompositionSurface::Bind` (`0x1db90`) increments
//!     `surf+0x28` (`binding_id`, monotonic, never reset by unbind) and inserts the
//!     new active buffer at the list head.
//! - `NtUnBindCompositionSurface` (`0x1e4f0..0x1e6aa`, `CCompositionSurface::UnBind`
//!   `0x1d1e8`, `RemoveAllBuffers` `0x1cfd4`, `CFlipExBuffer::SetInactive` `0x98770`):
//!   - 2 arguments `(hSurface, keep_history)`; requires `COMPOSITIONOBJECT_WRITE` (`0x2`).
//!   - `keep_history != 0` marks the active buffer inactive while keeping history.
//!   - `keep_history == 0` removes all active and inactive buffers.
//!   - Succeeds when already unbound.
//! - `NtQueryCompositionSurfaceBinding` (`0x1f030..0x1f269`, `CFlipExBuffer::GetProperties`
//!   `0x1b990`/`0x1bb10`):
//!   - 3 arguments `(hSurface, const uint64_t* opt_binding_id, CSM_BUFFER_INFO* out_info)`.
//!   - Requires `COMPOSITIONOBJECT_READ` (`0x1`).
//!   - `opt_binding_id == NULL` or `*opt_binding_id == 0` queries `surf.last_binding_id`
//!     (`0x1f14e..0x1f153`); nonzero queries that exact `binding_id` across active and
//!     inactive history (`0x1f157..0x1f17f`), returning `STATUS_NOT_FOUND` (`0xC0000225`)
//!     if absent.
//!   - Output writeout (`0x1f1b7..0x1f205`) always runs: `out_info == NULL` overrides
//!     status to `STATUS_INVALID_PARAMETER`; unwritable `out_info` overrides to
//!     `STATUS_ACCESS_VIOLATION`; writable `out_info` receives zeroed `0x520` bytes on
//!     error or populated `CSM_BUFFER_INFO` (with realization handles, semaphore/sync
//!     handles, and single-realization process name zeroed) on success.
//! - FlipManager exclusivity (`CContentResource::Initialize` `0x5382e..0x53838` and
//!   `CContentResource::~CContentResource` `0x5b094 -> 0x65140 -> 0x642b0 -> 0x1d1e8(1)`):
//!   - `NtFlipObjectAddContent` with `FlipContentHCompSurf` fails with
//!     `STATUS_INVALID_PARAMETER` while the surface has an active bound buffer, and
//!     succeeds once unbound (`keep_history` 1 or 0).
//!
//! # Documented honest restrictions
//! - Non-DWM, single-process guest-local scope: no DWM `CTokenManager` or win32k
//!   windowed-swapchain callouts.
//! - Restricted to single live `DxgkSharedResource` realizations (`realization_count == 1`),
//!   with zero `hwnd` (`+0x488`), `hSemaphore` (`+0x490`), and `hSharedSync` (`+0x498`);
//!   multi-realization (`2..=31`) or non-null optional handles / `hwnd` return
//!   `STATUS_NOT_SUPPORTED`.
//! - Unreadable non-null `binding_id` in `NtQueryCompositionSurfaceBinding` returns
//!   `STATUS_ACCESS_VIOLATION` via checked guest memory (rather than reproducing retail
//!   `0x1f0b6`'s dead-store SEH swallow into `0`).

use crate::handles::{self, KObject};
use crate::kernel32::{guest::OutputBatch, memory};
use crate::misc::dcomp;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH,
    STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

mod stats;
mod realization;
pub use realization::{NtOpenCompositionSurfaceDirtyRegion, NtOpenCompositionSurfaceRealizationInfo};
pub use stats::{
    NtQueryCompositionSurfaceStatistics, NtSetCompositionSurfaceAnalogExclusive,
    NtSetCompositionSurfaceBufferUsage, NtSetCompositionSurfaceStatistics,
};

const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as i32;
/// Retail `dxgkrnl.sys` `0x1ec9a` / `0x1dbfd` status when binding an already-bound surface.
const STATUS_SURFACE_ALREADY_BOUND: NTSTATUS = 0xC000_0510u32 as i32;

const CSM_BUFFER_INFO_SIZE: usize = 0x520;
const CSM_ATTRS_OFFSET: usize = 0x010;
const CSM_ATTRS_SIZE: usize = 0x090;
const CSM_SWAPCHAIN_OFFSET: usize = 0x0a0;
const CSM_REALIZATIONS_OFFSET: usize = 0x0a8;
const CSM_HWND_OFFSET: usize = 0x488;
const CSM_SEMAPHORE_OFFSET: usize = 0x490;
const CSM_SHARED_SYNC_OFFSET: usize = 0x498;

const CSM_BUFFER_TYPE_FLIPEX: u32 = 2;
const CSM_MAX_REALIZATIONS: u32 = 31;
const MAX_SURFACE_HISTORY: usize = 1024;
const CSM_BUFFER_STATS_SIZE: usize = 0x40;

struct BoundBuffer {
    binding_id: u64,
    active: bool,
    has_statistics: bool,
    statistics: [u8; CSM_BUFFER_STATS_SIZE],
    attributes: [u8; CSM_ATTRS_SIZE],
    realization_type: u32,
    realization_count: u32,
    resource: Arc<dyn KObject>,
    metadata: [u8; 24],
}

impl BoundBuffer {
    fn to_buffer_info(&self) -> [u8; CSM_BUFFER_INFO_SIZE] {
        let mut out = [0u8; CSM_BUFFER_INFO_SIZE];
        out[0..4].copy_from_slice(&CSM_BUFFER_TYPE_FLIPEX.to_le_bytes());
        out[8..16].copy_from_slice(&self.binding_id.to_le_bytes());
        out[CSM_ATTRS_OFFSET..CSM_ATTRS_OFFSET + CSM_ATTRS_SIZE]
            .copy_from_slice(&self.attributes);
        out[CSM_SWAPCHAIN_OFFSET..CSM_SWAPCHAIN_OFFSET + 4]
            .copy_from_slice(&self.realization_type.to_le_bytes());
        out[CSM_SWAPCHAIN_OFFSET + 4..CSM_SWAPCHAIN_OFFSET + 8]
            .copy_from_slice(&self.realization_count.to_le_bytes());
        out
    }
}

#[derive(Default)]
struct SurfaceBindings {
    last_binding_id: u64,
    analog_exclusive: bool,
    /// Newest first, matching `InsertHeadList` at `dxgkrnl.sys` `0x1dba7..0x1dbc3`.
    buffers: VecDeque<BoundBuffer>,
}

impl SurfaceBindings {
    fn has_active(&self) -> bool {
        self.buffers.front().is_some_and(|b| b.active)
    }

    fn active_buffer(&self) -> Option<&BoundBuffer> {
        self.buffers.front().filter(|b| b.active)
    }

    fn find(&self, requested_id: u64) -> Option<&BoundBuffer> {
        let target = if requested_id == 0 {
            self.last_binding_id
        } else {
            requested_id
        };
        if target == 0 {
            return None;
        }
        self.buffers.iter().find(|b| b.binding_id == target)
    }

    fn find_exact_mut(&mut self, binding_id: u64) -> Option<&mut BoundBuffer> {
        self.buffers.iter_mut().find(|b| b.binding_id == binding_id)
    }
}

static SURFACE_BINDINGS: LazyLock<Mutex<HashMap<u64, SurfaceBindings>>> =
    LazyLock::new(Default::default);

fn lock_bindings() -> crate::thread::DeferLockGuard<MutexGuard<'static, HashMap<u64, SurfaceBindings>>> {
    crate::thread::defer_lock(&SURFACE_BINDINGS)
}

/// Drops all active and inactive binding state (and retained `DxgkSharedResource`
/// references) when the underlying `CompositionSurfaceHandle` object is destroyed.
pub(crate) fn retire_surface(surface_id: u64) {
    let removed = lock_bindings().remove(&surface_id);
    drop(removed);
}

/// Returns `true` iff `surface_id` currently has an active bound buffer
/// (`CCompositionSurface::GetActiveBuffer` `0x1d434`).
pub(super) fn has_active_binding(surface_id: u64) -> bool {
    lock_bindings()
        .get(&surface_id)
        .is_some_and(SurfaceBindings::has_active)
}

/// Marks any active binding on `surface_id` inactive while preserving history
/// (`CCompositionSurface::UnBind(surf, 1)` `0x1d1e8`, called from
/// `CContentResource::~CContentResource` `0x5b094 -> 0x65140 -> 0x642b0`).
pub(super) fn unbind_inactive_by_id(surface_id: u64) {
    let mut map = lock_bindings();
    if let Some(entry) = map.get_mut(&surface_id) {
        if let Some(front) = entry.buffers.front_mut() {
            front.active = false;
        }
    }
}

fn is_pseudo_or_null(h: HANDLE) -> bool {
    h.is_null() || h == handles::CURRENT_PROCESS || h == handles::CURRENT_THREAD
}

pub(super) fn resolve_surface(
    surface: HANDLE,
    required_access: u32,
) -> Result<(u64, Arc<dyn KObject>), NTSTATUS> {
    if is_pseudo_or_null(surface) {
        return Err(STATUS_INVALID_HANDLE);
    }
    let Some(obj) = handles::get(surface) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    let pinned = obj.as_any().downcast_ref::<dcomp::CompositionSurfaceHandle>()
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)?;
    if (pinned.access & required_access) != required_access {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok((pinned.id, obj))
}

fn resolve_shared_resource(handle: HANDLE) -> Result<Arc<dyn KObject>, NTSTATUS> {
    if handle.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return Err(STATUS_INVALID_HANDLE);
    }
    super::kmt::composition_resource(handle)
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap())
}

unsafe fn read_guest_exact(ptr: *const u8, dst: &mut [u8]) -> Result<(), NTSTATUS> {
    if !memory::guest_io_accessible(ptr as usize, dst.len(), false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    memory::read_guest_io_bytes(ptr, dst).map_err(|_| STATUS_ACCESS_VIOLATION)
}

unsafe fn read_guest_u64(ptr: *const u64) -> Result<u64, NTSTATUS> {
    let mut raw = [0u8; 8];
    read_guest_exact(ptr.cast(), &mut raw)?;
    Ok(u64::from_le_bytes(raw))
}

struct ParsedBufferSpec {
    metadata: [u8; 24],
    attributes: [u8; CSM_ATTRS_SIZE],
    realization_type: u32,
    realization_count: u32,
    resource: Arc<dyn KObject>,
}

fn parse_and_validate_buffer_info(raw: &[u8; CSM_BUFFER_INFO_SIZE]) -> Result<ParsedBufferSpec, NTSTATUS> {
    // 1. Buffer type must be 2 (FlipEx); legacy type 1 is rejected in Win11 (0x1db01).
    let buffer_type = read_u32_le(raw, 0);
    if buffer_type != CSM_BUFFER_TYPE_FLIPEX {
        return Err(STATUS_INVALID_PARAMETER);
    }

    // 2. Validate CSM_BUFFER_ATTRIBUTES (0x1d52c / 0x1d6d8).
    let alpha_mode = read_u32_le(raw, CSM_ATTRS_OFFSET);
    if alpha_mode > 3 || alpha_mode == 2 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let scaling = read_u32_le(raw, CSM_ATTRS_OFFSET + 0x10);
    if scaling > 2 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let flags = read_u32_le(raw, CSM_ATTRS_OFFSET + 0x88);
    if (flags & 0x10) != 0 {
        let rotation = read_u32_le(raw, CSM_ATTRS_OFFSET + 0x44);
        if !(1..=4).contains(&rotation) {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }

    // 3. Validate CSM_SWAPCHAIN_BUFFER_INFO_EX header (0x1d485..0x1d49c).
    let realization_type = read_u32_le(raw, CSM_SWAPCHAIN_OFFSET);
    if !(2..=4).contains(&realization_type) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let realization_count = read_u32_le(raw, CSM_SWAPCHAIN_OFFSET + 4);
    if realization_count == 0 || realization_count > CSM_MAX_REALIZATIONS {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if realization_count > 1 {
        return Err(STATUS_NOT_SUPPORTED);
    }

    // 4. Reject optional handles and HWND that require unsupported semaphore/sync
    //    or win32k windowed-swapchain callouts.
    let hwnd = read_u64_le(raw, CSM_HWND_OFFSET);
    let h_semaphore = read_u64_le(raw, CSM_SEMAPHORE_OFFSET);
    let h_shared_sync = read_u64_le(raw, CSM_SHARED_SYNC_OFFSET);
    if hwnd != 0 || h_semaphore != 0 || h_shared_sync != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }

    // 5. Resolve single live KMT DxgkSharedResource realization handle (0x1d906 / 0x1db11).
    let h_resource = read_u64_le(raw, CSM_REALIZATIONS_OFFSET) as usize as HANDLE;
    let resource = resolve_shared_resource(h_resource)?;

    // 6. Copy 0x90-byte attributes and apply non-DWM bit 0x40 normalization (0x1da68..0x1dacc).
    let mut attributes = [0u8; CSM_ATTRS_SIZE];
    attributes.copy_from_slice(&raw[CSM_ATTRS_OFFSET..CSM_ATTRS_OFFSET + CSM_ATTRS_SIZE]);
    if (flags & 0xD0) != 0xD0 {
        let masked = flags & !0x40;
        attributes[0x88..0x8c].copy_from_slice(&masked.to_le_bytes());
    }

    Ok(ParsedBufferSpec {
        metadata: raw[CSM_REALIZATIONS_OFFSET + 8..CSM_REALIZATIONS_OFFSET + 32].try_into().unwrap(),
        attributes,
        realization_type,
        realization_count,
        resource,
    })
}

/// Binds a single live KMT `DxgkSharedResource` FlipEx (`type == 2`) buffer to a
/// guest `CompositionSurfaceHandle` (`COMPOSITIONOBJECT_WRITE` required) and
/// writes the monotonic 64-bit binding identifier to `out_binding_id`.
pub unsafe extern "win64" fn NtBindCompositionSurface(
    surface: HANDLE,
    keep_history: u32,
    _window_flag: u32,
    _buffer_flag: u32,
    buffer_info: *const u8,
    out_binding_id: *mut u64,
) -> NTSTATUS {
    // Retail 0x1eb63..0x1ebd7 + 0x1edb4..0x1ede7: NULL out_binding_id always yields
    // STATUS_INVALID_PARAMETER and unwritable out_binding_id yields STATUS_ACCESS_VIOLATION
    // without mutating surface state.
    if out_binding_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(output) = OutputBatch::capture([(out_binding_id as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if buffer_info.is_null() {
        return if output.publish([&[0; 8]]) {
            STATUS_INVALID_PARAMETER
        } else {
            STATUS_ACCESS_VIOLATION
        };
    }

    let mut raw_info = [0u8; CSM_BUFFER_INFO_SIZE];
    let read = read_guest_exact(buffer_info, &mut raw_info);
    if !output.publish([&[0; 8]]) {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(status) = read {
        return status;
    }

    let (surface_id, _surface_obj) = match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_WRITE)
    {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };

    // Retail 0x1ec90..0x1ecb9 checks active binding before validating buffer contents.
    if has_active_binding(surface_id) {
        return STATUS_SURFACE_ALREADY_BOUND;
    }

    let spec = match parse_and_validate_buffer_info(&raw_info) {
        Ok(parsed) => parsed,
        Err(status) => return status,
    };

    let drained_inactive = {
        let mut map = lock_bindings();
        if !map.contains_key(&surface_id) && map.try_reserve(1).is_err() {
            return STATUS_NO_MEMORY;
        }
        let entry = map.entry(surface_id).or_default();
        if entry.has_active() {
            return STATUS_SURFACE_ALREADY_BOUND;
        }
        let Some(next_id) = entry.last_binding_id.checked_add(1) else {
            return STATUS_NO_MEMORY;
        };
        let mut replacement = VecDeque::new();
        let destination = if keep_history == 0 { &mut replacement } else { &mut entry.buffers };
        if destination.len() >= MAX_SURFACE_HISTORY || destination.try_reserve(1).is_err() {
            return STATUS_NO_MEMORY;
        }
        // Copy out before the infallible commit. No observer can see an ID
        // subsequently rolled back, or race rollback with unbind/rebind.
        if !output.publish([&next_id.to_le_bytes()]) {
            return STATUS_ACCESS_VIOLATION;
        }
        if keep_history == 0 {
            std::mem::swap(&mut entry.buffers, &mut replacement);
        }
        entry.last_binding_id = next_id;
        entry.buffers.push_front(BoundBuffer {
            binding_id: next_id,
            active: true,
            has_statistics: false,
            statistics: [0u8; CSM_BUFFER_STATS_SIZE],
            attributes: spec.attributes,
            realization_type: spec.realization_type,
            realization_count: spec.realization_count,
            resource: spec.resource,
            metadata: spec.metadata,
        });
        replacement
    };

    // Release drained inactive buffer resources outside SURFACE_BINDINGS lock.
    drop(drained_inactive);
    STATUS_SUCCESS
}

/// Unbinds the active buffer on a `CompositionSurfaceHandle`
/// (`COMPOSITIONOBJECT_WRITE` required): `keep_history != 0` marks the active
/// buffer inactive while retaining queryable history; `keep_history == 0`
/// removes all active and inactive buffers.
pub unsafe extern "win64" fn NtUnBindCompositionSurface(
    surface: HANDLE,
    keep_history: u32,
) -> NTSTATUS {
    let (surface_id, _surface_obj) = match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_WRITE)
    {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };

    let dropped = {
        let mut map = lock_bindings();
        if let Some(entry) = map.get_mut(&surface_id) {
            if keep_history != 0 {
                if let Some(front) = entry.buffers.front_mut() {
                    front.active = false;
                }
                VecDeque::new()
            } else {
                std::mem::take(&mut entry.buffers)
            }
        } else {
            VecDeque::new()
        }
    };
    // Drop released DxgkSharedResource references outside the lock.
    drop(dropped);
    STATUS_SUCCESS
}

/// Queries a `0x520`-byte `CSM_BUFFER_INFO` for an active or inactive binding
/// on a `CompositionSurfaceHandle` (`COMPOSITIONOBJECT_READ` required).
pub unsafe extern "win64" fn NtQueryCompositionSurfaceBinding(
    surface: HANDLE,
    binding_id: *const u64,
    out_buffer_info: *mut u8,
) -> NTSTATUS {
    let mut out = [0u8; CSM_BUFFER_INFO_SIZE];
    let output = OutputBatch::capture([(out_buffer_info as usize, CSM_BUFFER_INFO_SIZE)]);

    let requested_id = if binding_id.is_null() {
        Ok(0u64)
    } else {
        read_guest_u64(binding_id)
    };

    let status = match requested_id {
        Err(av) => av,
        Ok(req_id) => match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_READ) {
            Err(status) => status,
            Ok((surface_id, _surface_obj)) => {
                let map = lock_bindings();
                match map.get(&surface_id).and_then(|e| e.find(req_id)) {
                    Some(buf) => {
                        out = buf.to_buffer_info();
                        STATUS_SUCCESS
                    }
                    None => STATUS_NOT_FOUND,
                }
            }
        },
    };

    // Retail 0x1f1b7..0x1f205 always executes output copyout: NULL overrides to
    // STATUS_INVALID_PARAMETER, unwritable overrides to STATUS_ACCESS_VIOLATION,
    // writable receives zeroed 0x520 bytes on error or populated info on success.
    if out_buffer_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !output.is_some_and(|dst| dst.publish([&out])) {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::process::{GetCurrentProcess, GetCurrentProcessId};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle};
    use crate::misc::win32u::{adapter, composition, flip110, kmt};
    use crate::teb;
    use crate::types::{FALSE, S_OK, TRUE};
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    const SENTINEL_ID: u64 = 0xfeed_face_cafe_babe;

    const GUID_FLIP_CONTENT_HCOMPSURF: [u8; 16] = [
        0x10, 0x68, 0xc9, 0x13, 0xe9, 0x4f, 0x62, 0x47,
        0x9d, 0x34, 0x5b, 0x7b, 0x5a, 0x28, 0xa5, 0xc4,
    ];

    #[repr(C)]
    struct FlipPropertyItem {
        guid: [u8; 16],
        size: u32,
        pad: u32,
        data: *const u8,
    }

    #[repr(align(4096))]
    pub(super) struct AlignedPage(pub(super) [u8; 4096]);

    pub(super) unsafe fn open_kmt_device() -> Option<(u32, u32)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut ad_pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(adapter::open_from_luid(ad_pkt.as_mut_ptr().cast()), STATUS_SUCCESS);
        let ad = ad_pkt[2];

        let mut dev_buf = [0u8; 64];
        kmt::write(dev_buf.as_mut_ptr(), 0, ad);
        assert_eq!(kmt::NtGdiDdDDICreateDevice(dev_buf.as_mut_ptr()), STATUS_SUCCESS);
        let dev = kmt::read::<u32>(dev_buf.as_ptr(), 12);
        assert_ne!(dev, 0);
        Some((ad, dev))
    }

    pub(super) unsafe fn close_kmt_device(ad: u32, dev: u32) {
        assert_eq!(
            kmt::NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(dev).cast()),
            STATUS_SUCCESS
        );
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(ad).cast()),
            STATUS_SUCCESS
        );
    }

    pub(super) unsafe fn make_shared_resource(dev: u32, page: *mut u8) -> (u32, HANDLE) {
        let standard = [1u64, 4096u64, 0u64];
        let mut info = [0u8; 96];
        kmt::write(info.as_mut_ptr(), 8, page);
        let mut desc = [0u8; 72];
        kmt::write(desc.as_mut_ptr(), 0, dev);
        kmt::write(desc.as_mut_ptr(), 32, standard.as_ptr());
        kmt::write(desc.as_mut_ptr(), 44, 1u32);
        kmt::write(desc.as_mut_ptr(), 48, info.as_mut_ptr());
        kmt::write(desc.as_mut_ptr(), 56, 0x10063u32);
        assert_eq!(kmt::NtGdiDdDDICreateAllocation2(desc.as_mut_ptr()), STATUS_SUCCESS);
        let res = kmt::read::<u32>(desc.as_ptr(), 4);
        let mut nt_handle: HANDLE = null_mut();
        assert_eq!(
            kmt::NtGdiDdDDIShareObjects(1, &res, null(), 0x000f_0000, &mut nt_handle),
            STATUS_SUCCESS
        );
        (res, nt_handle)
    }

    unsafe fn make_shared_sync(dev: u32) -> (u32, HANDLE) {
        let mut desc = [0u8; 96];
        kmt::write(desc.as_mut_ptr(), 0, dev);
        kmt::write(desc.as_mut_ptr(), 8, 5u32);
        kmt::write(desc.as_mut_ptr(), 12, 3u32);
        assert_eq!(
            kmt::NtGdiDdDDICreateSynchronizationObject2(desc.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let sync_token = kmt::read::<u32>(desc.as_ptr(), 88);
        let mut nt_handle: HANDLE = null_mut();
        assert_eq!(
            kmt::NtGdiDdDDIShareObjects(1, &sync_token, null(), 0x001f_0000, &mut nt_handle),
            STATUS_SUCCESS
        );
        (sync_token, nt_handle)
    }

    pub(super) fn build_buffer_info(
        h_resource: HANDLE,
        alpha_mode: u32,
        scaling: u32,
        rotation: u32,
        flags: u32,
        realization_type: u32,
        tag_byte: u8,
    ) -> [u8; CSM_BUFFER_INFO_SIZE] {
        let mut info = [0u8; CSM_BUFFER_INFO_SIZE];
        info[0..4].copy_from_slice(&CSM_BUFFER_TYPE_FLIPEX.to_le_bytes());
        info[CSM_ATTRS_OFFSET..CSM_ATTRS_OFFSET + 4].copy_from_slice(&alpha_mode.to_le_bytes());
        info[CSM_ATTRS_OFFSET + 0x10..CSM_ATTRS_OFFSET + 0x14]
            .copy_from_slice(&scaling.to_le_bytes());
        info[CSM_ATTRS_OFFSET + 0x20] = tag_byte;
        info[CSM_ATTRS_OFFSET + 0x44..CSM_ATTRS_OFFSET + 0x48]
            .copy_from_slice(&rotation.to_le_bytes());
        info[CSM_ATTRS_OFFSET + 0x88..CSM_ATTRS_OFFSET + 0x8c]
            .copy_from_slice(&flags.to_le_bytes());
        info[CSM_SWAPCHAIN_OFFSET..CSM_SWAPCHAIN_OFFSET + 4]
            .copy_from_slice(&realization_type.to_le_bytes());
        info[CSM_SWAPCHAIN_OFFSET + 4..CSM_SWAPCHAIN_OFFSET + 8]
            .copy_from_slice(&1u32.to_le_bytes());
        info[CSM_REALIZATIONS_OFFSET..CSM_REALIZATIONS_OFFSET + 8]
            .copy_from_slice(&(h_resource as usize as u64).to_le_bytes());
        info
    }

    #[test]
    fn bind_query_history_duplicates_lifetime_and_teardown() {
        unsafe {
            let Some((ad, dev)) = open_kmt_device() else {
                return;
            };
            let mut page1 = AlignedPage([0u8; 4096]);
            let mut page2 = AlignedPage([0u8; 4096]);
            let (res1, h_res1) = make_shared_resource(dev, page1.0.as_mut_ptr());
            let (res2, h_res2) = make_shared_resource(dev, page2.0.as_mut_ptr());
            let res1_obj = handles::get(h_res1).unwrap();
            let res2_obj = handles::get(h_res2).unwrap();
            assert_eq!(Arc::strong_count(&res1_obj), 2);

            let mut h_surf: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_surf,
                ),
                STATUS_SUCCESS
            );
            let (surf_id, _) = dcomp::composition_surface_info(h_surf).unwrap();

            // Unbound surface query returns STATUS_NOT_FOUND and zeros out_buffer_info.
            let mut out = [0xAAu8; CSM_BUFFER_INFO_SIZE];
            teb::set_last_error(0x3090_1111);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, null(), out.as_mut_ptr()),
                STATUS_NOT_FOUND
            );
            assert!(out.iter().all(|&b| b == 0));
            assert_eq!(teb::last_error(), 0x3090_1111);

            // Bind #1 with flags=0x50 (bit 0x40 cleared on non-DWM without 0x80) and rotation=2.
            let in1 = build_buffer_info(h_res1, 1, 2, 2, 0x50, 2, 0x31);
            let mut id1 = SENTINEL_ID;
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, in1.as_ptr(), &mut id1),
                STATUS_SUCCESS
            );
            assert_eq!(id1, 1);
            assert!(has_active_binding(surf_id));
            assert_eq!(Arc::strong_count(&res1_obj), 3);

            // Closing caller's h_res1 keeps the bound kernel resource alive.
            assert_eq!(CloseHandle(h_res1), TRUE);
            assert_eq!(Arc::strong_count(&res1_obj), 2);

            // Duplicate bind while active -> 0xC0000510 and zeroed out_binding_id.
            let mut dup_id = SENTINEL_ID;
            assert_eq!(
                NtBindCompositionSurface(h_surf, 1, 0, 0, in1.as_ptr(), &mut dup_id),
                STATUS_SURFACE_ALREADY_BOUND
            );
            assert_eq!(dup_id, 0);

            // Query via original and duplicated handles (NtDCompositionDuplicateHandleToProcess
            // and DuplicateHandle) returns identical CSM_BUFFER_INFO without leaking hResource.
            let pid = GetCurrentProcessId() as i32;
            let cur = GetCurrentProcess();
            let mut h_alias_dcomp: HANDLE = null_mut();
            let mut h_alias_win32: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(
                    h_surf,
                    pid,
                    &mut h_alias_dcomp,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                DuplicateHandle(
                    cur,
                    h_surf,
                    cur,
                    &mut h_alias_win32,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ),
                TRUE
            );

            for h in [h_surf, h_alias_dcomp, h_alias_win32] {
                out.fill(0xCC);
                assert_eq!(
                    NtQueryCompositionSurfaceBinding(h, null(), out.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(read_u32_le(&out, 0), CSM_BUFFER_TYPE_FLIPEX);
                assert_eq!(read_u64_le(&out, 8), id1);
                assert_eq!(read_u32_le(&out, CSM_ATTRS_OFFSET), 1);
                assert_eq!(read_u32_le(&out, CSM_ATTRS_OFFSET + 0x10), 2);
                assert_eq!(out[CSM_ATTRS_OFFSET + 0x20], 0x31);
                assert_eq!(read_u32_le(&out, CSM_ATTRS_OFFSET + 0x44), 2);
                assert_eq!(read_u32_le(&out, CSM_ATTRS_OFFSET + 0x88), 0x10);
                assert_eq!(read_u32_le(&out, CSM_SWAPCHAIN_OFFSET), 2);
                assert_eq!(read_u32_le(&out, CSM_SWAPCHAIN_OFFSET + 4), 1);
                assert_eq!(read_u64_le(&out, CSM_REALIZATIONS_OFFSET), 0);
                assert_eq!(read_u64_le(&out, CSM_HWND_OFFSET), 0);
            }

            // UnBind(h, 1) marks active binding inactive while preserving history and resource ref.
            assert_eq!(NtUnBindCompositionSurface(h_alias_dcomp, 1), STATUS_SUCCESS);
            assert!(!has_active_binding(surf_id));
            assert_eq!(Arc::strong_count(&res1_obj), 2);
            let zero_id = 0u64;
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, &zero_id, out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read_u64_le(&out, 8), id1);

            // Re-bind with keep_history=1 preserves id1 and adds id2 (flags=0xD0 keeps 0x40).
            let in2 = build_buffer_info(h_res2, 3, 0, 4, 0xD0, 4, 0x72);
            let mut id2 = 0u64;
            assert_eq!(
                NtBindCompositionSurface(h_alias_win32, 1, 0, 0, in2.as_ptr(), &mut id2),
                STATUS_SUCCESS
            );
            assert_eq!(id2, 2);
            assert_eq!(Arc::strong_count(&res1_obj), 2);
            assert_eq!(Arc::strong_count(&res2_obj), 3);

            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, null(), out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read_u64_le(&out, 8), id2);
            assert_eq!(read_u32_le(&out, CSM_ATTRS_OFFSET + 0x88), 0xD0);
            assert_eq!(read_u32_le(&out, CSM_SWAPCHAIN_OFFSET), 4);
            assert_eq!(out[CSM_ATTRS_OFFSET + 0x20], 0x72);

            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, &id1, out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read_u64_le(&out, 8), id1);
            assert_eq!(out[CSM_ATTRS_OFFSET + 0x20], 0x31);

            // UnBind(h, 0) clears both active and inactive buffers and releases resource refs.
            assert_eq!(NtUnBindCompositionSurface(h_surf, 0), STATUS_SUCCESS);
            assert!(!has_active_binding(surf_id));
            assert_eq!(Arc::strong_count(&res1_obj), 1);
            assert_eq!(Arc::strong_count(&res2_obj), 2);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, null(), out.as_mut_ptr()),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, &id1, out.as_mut_ptr()),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, &id2, out.as_mut_ptr()),
                STATUS_NOT_FOUND
            );

            // Re-bind after UnBind(h, 0) yields monotonic id3 == 3, then test last-handle teardown.
            let mut id3 = 0u64;
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, in2.as_ptr(), &mut id3),
                STATUS_SUCCESS
            );
            assert_eq!(id3, 3);
            assert_eq!(CloseHandle(h_res2), TRUE);
            assert_eq!(Arc::strong_count(&res2_obj), 2);

            // Closing original and first alias keeps surface + binding alive via second alias.
            assert_eq!(CloseHandle(h_surf), TRUE);
            assert_eq!(CloseHandle(h_alias_dcomp), TRUE);
            assert!(has_active_binding(surf_id));
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_alias_win32, null(), out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read_u64_le(&out, 8), id3);

            // Closing last handle triggers CompositionSurfaceHandle teardown.
            assert_eq!(CloseHandle(h_alias_win32), TRUE);
            assert!(!has_active_binding(surf_id));
            assert!(!lock_bindings().contains_key(&surf_id));
            assert_eq!(Arc::strong_count(&res2_obj), 1);

            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res1]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res2]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            close_kmt_device(ad, dev);
        }
    }

    #[test]
    fn flip_add_content_exclusivity_and_access_validation() {
        unsafe {
            let Some((ad, dev)) = open_kmt_device() else {
                return;
            };
            let mut page = AlignedPage([0u8; 4096]);
            let (res, h_res) = make_shared_resource(dev, page.0.as_mut_ptr());
            let (sync_tok, h_sync) = make_shared_sync(dev);

            let mut h_ro: HANDLE = null_mut();
            let mut h_wo: HANDLE = null_mut();
            let mut h_rw: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_READ,
                    &mut h_ro,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                dcomp::DCompositionCreateSurfaceHandle(
                    dcomp::COMPOSITIONOBJECT_WRITE,
                    null(),
                    &mut h_wo,
                ),
                S_OK
            );
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_rw,
                ),
                STATUS_SUCCESS
            );

            let valid_in = build_buffer_info(h_res, 0, 0, 0, 0, 2, 0x55);
            let mut id = SENTINEL_ID;
            let mut out = [0xEEu8; CSM_BUFFER_INFO_SIZE];

            // Access rights enforcement: READ(1) vs WRITE(2).
            assert_eq!(
                NtBindCompositionSurface(h_ro, 0, 0, 0, valid_in.as_ptr(), &mut id),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(id, 0);
            assert_eq!(NtUnBindCompositionSurface(h_ro, 0), STATUS_ACCESS_DENIED);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_ro, null(), out.as_mut_ptr()),
                STATUS_NOT_FOUND
            );

            assert_eq!(
                NtBindCompositionSurface(h_wo, 0, 0, 0, valid_in.as_ptr(), &mut id),
                STATUS_SUCCESS
            );
            assert_eq!(id, 1);
            out.fill(0xEE);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_wo, null(), out.as_mut_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert!(out.iter().all(|&b| b == 0));
            assert_eq!(NtUnBindCompositionSurface(h_wo, 0), STATUS_SUCCESS);

            // Foreign and invalid handles.
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(
                NtBindCompositionSurface(ev, 0, 0, 0, valid_in.as_ptr(), &mut id),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtUnBindCompositionSurface(ev, 0), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(ev, null(), out.as_mut_ptr()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtBindCompositionSurface(null_mut(), 0, 0, 0, valid_in.as_ptr(), &mut id),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(NtUnBindCompositionSurface(handles::CURRENT_PROCESS, 0), STATUS_INVALID_HANDLE);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(handles::CURRENT_THREAD, null(), out.as_mut_ptr()),
                STATUS_INVALID_HANDLE
            );

            // Structural validation & documented restrictions.
            let mut bad = valid_in;
            bad[0..4].copy_from_slice(&1u32.to_le_bytes()); // legacy type 1
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_PARAMETER
            );
            bad = build_buffer_info(h_res, 2, 0, 0, 0, 2, 0); // alpha_mode=2 invalid
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_PARAMETER
            );
            bad = build_buffer_info(h_res, 0, 3, 0, 0, 2, 0); // scaling=3 invalid
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_PARAMETER
            );
            bad = build_buffer_info(h_res, 0, 0, 0, 0x10, 2, 0); // flags&0x10 needs rot 1..=4
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_PARAMETER
            );
            bad = build_buffer_info(h_res, 0, 0, 0, 0, 1, 0); // realization_type=1 invalid
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_PARAMETER
            );
            bad = valid_in;
            bad[CSM_SWAPCHAIN_OFFSET + 4..CSM_SWAPCHAIN_OFFSET + 8]
                .copy_from_slice(&2u32.to_le_bytes()); // multi-realization unsupported
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_NOT_SUPPORTED
            );
            bad = valid_in;
            bad[CSM_HWND_OFFSET..CSM_HWND_OFFSET + 8].copy_from_slice(&0x10040u64.to_le_bytes());
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_NOT_SUPPORTED
            );
            bad = valid_in;
            bad[CSM_SEMAPHORE_OFFSET..CSM_SEMAPHORE_OFFSET + 8]
                .copy_from_slice(&(ev as usize as u64).to_le_bytes());
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_NOT_SUPPORTED
            );
            bad = valid_in;
            bad[CSM_SHARED_SYNC_OFFSET..CSM_SHARED_SYNC_OFFSET + 8]
                .copy_from_slice(&(h_sync as usize as u64).to_le_bytes());
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_NOT_SUPPORTED
            );
            bad = build_buffer_info(null_mut(), 0, 0, 0, 0, 2, 0);
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_PARAMETER
            );
            bad = build_buffer_info(h_sync, 0, 0, 0, 0, 2, 0);
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            bad = build_buffer_info(0x7777_4440usize as HANDLE, 0, 0, 0, 0, 2, 0);
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, bad.as_ptr(), &mut id),
                STATUS_INVALID_HANDLE
            );

            // Exclusive Flip AddContent vs active surface binding.
            let mut h_flip: HANDLE = null_mut();
            let mut h_prod: HANDLE = null_mut();
            let mut h_prod_ev: HANDLE = null_mut();
            assert_eq!(flip110::NtFlipObjectCreate(null_mut(), &mut h_flip), STATUS_SUCCESS);
            assert_eq!(
                flip110::NtFlipObjectOpen(h_flip, 1, &mut h_prod, &mut h_prod_ev),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, valid_in.as_ptr(), &mut id),
                STATUS_SUCCESS
            );
            let h_rw_u64 = h_rw as usize as u64;
            let prop = FlipPropertyItem {
                guid: GUID_FLIP_CONTENT_HCOMPSURF,
                size: 8,
                pad: 0,
                data: (&h_rw_u64 as *const u64).cast(),
            };
            let cid = 0x3091u64;
            assert_eq!(
                flip110::NtFlipObjectAddContent(
                    h_prod,
                    &cid,
                    1,
                    (&prop as *const FlipPropertyItem).cast(),
                ),
                STATUS_INVALID_PARAMETER
            );
            // UnBind(h, 1) leaves inactive history and unblocks NtFlipObjectAddContent.
            assert_eq!(NtUnBindCompositionSurface(h_rw, 1), STATUS_SUCCESS);
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_rw, null(), out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                flip110::NtFlipObjectAddContent(
                    h_prod,
                    &cid,
                    1,
                    (&prop as *const FlipPropertyItem).cast(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(flip110::NtFlipObjectRemoveContent(h_prod, &cid), STATUS_SUCCESS);

            assert_eq!(CloseHandle(h_prod_ev), TRUE);
            assert_eq!(CloseHandle(h_prod), TRUE);
            assert_eq!(CloseHandle(h_flip), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(CloseHandle(h_rw), TRUE);
            assert_eq!(CloseHandle(h_wo), TRUE);
            assert_eq!(CloseHandle(h_ro), TRUE);
            assert_eq!(CloseHandle(h_sync), TRUE);
            assert_eq!(CloseHandle(h_res), TRUE);

            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            assert_eq!(
                kmt::NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(sync_tok).cast()),
                STATUS_SUCCESS
            );
            close_kmt_device(ad, dev);
        }
    }

    #[test]
    fn checked_guest_memory_unaligned_and_guard_pages() {
        unsafe {
            let Some((ad, dev)) = open_kmt_device() else {
                return;
            };
            let mut page = AlignedPage([0u8; 4096]);
            let (res, h_res) = make_shared_resource(dev, page.0.as_mut_ptr());

            let mut h_surf: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_surf,
                ),
                STATUS_SUCCESS
            );

            let guard_pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!guard_pair.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard_pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                as *mut u8;
            assert!(!ro_page.is_null());
            assert_eq!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            let valid_in = build_buffer_info(h_res, 1, 1, 0, 0, 3, 0x99);
            let mut u_in = [0x5Au8; CSM_BUFFER_INFO_SIZE + 2];
            u_in[1..1 + CSM_BUFFER_INFO_SIZE].copy_from_slice(&valid_in);
            let mut u_id = [0x6Bu8; 10];
            let mut u_out = [0x7Cu8; CSM_BUFFER_INFO_SIZE + 2];

            // NULL and unwritable outputs fail without mutating surface binding state.
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, valid_in.as_ptr(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, valid_in.as_ptr(), ro_page.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtBindCompositionSurface(
                    h_surf,
                    0,
                    0,
                    0,
                    valid_in.as_ptr(),
                    guard_pair.add(PAGE_STRIDE - 4).cast(),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtBindCompositionSurface(
                    h_surf,
                    0,
                    0,
                    0,
                    guard_pair.add(PAGE_STRIDE - 0x200),
                    u_id.as_mut_ptr().add(1).cast(),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(u64::from_le_bytes(u_id[1..9].try_into().unwrap()), 0);
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, null(), ro_page.cast()),
                STATUS_ACCESS_VIOLATION
            );

            // Unaligned bind & query preserve sentinel guard bytes.
            assert_eq!(
                NtBindCompositionSurface(
                    h_surf,
                    0,
                    0,
                    0,
                    u_in.as_ptr().add(1),
                    u_id.as_mut_ptr().add(1).cast(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!((u_id[0], u_id[9]), (0x6B, 0x6B));
            let bound_id = u64::from_le_bytes(u_id[1..9].try_into().unwrap());
            assert_eq!(bound_id, 1);

            assert_eq!(
                NtQueryCompositionSurfaceBinding(
                    h_surf,
                    u_id.as_ptr().add(1).cast(),
                    u_out.as_mut_ptr().add(1),
                ),
                STATUS_SUCCESS
            );
            assert_eq!((u_out[0], u_out[CSM_BUFFER_INFO_SIZE + 1]), (0x7C, 0x7C));
            assert_eq!(read_u64_le(&u_out[1..], 8), 1);
            assert_eq!(u_out[1 + CSM_ATTRS_OFFSET + 0x20], 0x99);

            // Query output/input fault precedence.
            assert_eq!(
                NtQueryCompositionSurfaceBinding(null_mut(), null(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtQueryCompositionSurfaceBinding(h_surf, null(), ro_page),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryCompositionSurfaceBinding(
                    h_surf,
                    null(),
                    guard_pair.add(PAGE_STRIDE - 0x200),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryCompositionSurfaceBinding(
                    h_surf,
                    guard_pair.add(PAGE_STRIDE - 4).cast(),
                    u_out.as_mut_ptr().add(1),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert!(u_out[1..1 + CSM_BUFFER_INFO_SIZE].iter().all(|&b| b == 0));

            assert_eq!(CloseHandle(h_surf), TRUE);
            assert_eq!(CloseHandle(h_res), TRUE);
            assert_eq!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(guard_pair.cast(), 0, MEM_RELEASE), TRUE);

            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            close_kmt_device(ad, dev);
        }
    }
}
