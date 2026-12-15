//! Guest-local composition input sink syscalls for `win32u.dll`
//! (`win32u::sink68`).
//!
//! # Implemented exports
//! - `NtUpdateInputSinkTransforms(entries: *const u8, count: u32) -> NTSTATUS`
//! - `NtCompositionSetDropTarget(handle: HANDLE, queue: *const u8, luid: *mut u64) -> NTSTATUS`
//! - `NtCreateCompositionInputSink(params: *const u8, out_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtCreateImplicitCompositionInputSink(params: *const u8, out_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtCloseCompositionInputSink(handle: HANDLE) -> NTSTATUS`
//! - `NtDuplicateCompositionInputSink(handle: HANDLE, out_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtQueryCompositionInputIsImplicit(handle: HANDLE, out_is_implicit: *mut u32) -> NTSTATUS`
//! - `NtQueryCompositionInputQueueAndTransform(handle: HANDLE, input_type: u32, out_queue: *mut u8, out_transform: *mut u8) -> NTSTATUS`
//! - `NtQueryCompositionInputSink(handle: HANDLE, out_query: *mut u8) -> NTSTATUS`
//! - `NtQueryCompositionInputSinkLuid(handle: HANDLE, out_luid: *mut u64) -> NTSTATUS`
//! - `NtQueryCompositionInputSinkViewId(handle: HANDLE, out_view_id: *mut u32) -> NTSTATUS`
//!
//! # Primary factual ABI evidence (static read-only binary & catalog inspection)
//! - Retail x64 `win32kbase.sys` (`10.0.26100.863`, ImageBase `0x1c0000000`):
//!   - `NtCreateCompositionInputSink` (`0xc0a40`) /
//!     `NtCreateImplicitCompositionInputSink` (`0xc0770`) -> shared helper
//!     `0xc0a5c`, `0xc0c18`, validator `0xc0f0c`, queue validator `0xc2af0`,
//!     sink init `0xc1410` / `0xc1478`, queue init `0xc1558` / `0xc1658` /
//!     `0xc1750`, and `CInputSink` ctor `0xc2a18`:
//!     - `COMPOSITION_INPUT_SINK` layouts: V1 `0xe8` bytes (`cbSize: u32`,
//!       `viewId: u32`, 4 x `0x38`-byte queues at `+0x08/+0x40/+0x78/+0xb0`),
//!       V3 `0x128` bytes (adds 5th queue at `+0xe8`, `flags: u32` at `+0x120`
//!       where bit 0 is `Implicit`, 4-byte tail padding).
//!     - Each `0x38`-byte `COMPOSITION_INPUT_QUEUE`: `+0x00` `type: u32`
//!       (`0` = none, `1` = message, `2` = window, `3` = PID-matched window;
//!       `4` rejected with `"Input delivery requires window"` ->
//!       `STATUS_INVALID_PARAMETER`; `> 4` rejected with
//!       `STATUS_INVALID_PARAMETER`), `+0x08` `hwnd: u64` (sign bit of low 32
//!       bits rejected at `0xc2af0`), `+0x10..0x38` `0x28`-byte payload (for
//!       `type == 3`, `u32` at `+0x10` must match `PsGetProcessId` of `hwnd`
//!       at `0xc17c6..0xc1822`).
//!     - Allocates a unique LUID via `ZwAllocateLocallyUniqueId` (`0xc0e1f`,
//!       stored at `obj+0x10`), stores `viewId` at `obj+0xb0`, stores `flags`
//!       at `obj+0xb8`, and initializes the `0x40`-byte transform at
//!       `CInputSink+0x58` to the 4x4 identity matrix (`0xc2a6c..0xc2a80`).
//!   - `NtCloseCompositionInputSink` (`0x13aeb0`): forwards to `NtClose`.
//!   - `NtQueryCompositionInputIsImplicit` (`0xbeb50`): resolves handle via
//!     `CompositionInputObject::ResolveHandle` (`0xbef60`), reads
//!     `obj+0xb8 & 1`, writes 4-byte `BOOL`.
//!   - `NtQueryCompositionInputSinkLuid` (`0x1248c0`): resolves handle, reads
//!     8-byte `LUID` at `obj+0x10`.
//!   - `NtQueryCompositionInputSinkViewId` (`0xbea20`): resolves handle, reads
//!     4-byte `viewId` at `obj+0xb0`.
//!   - `NtQueryCompositionInputSink` (`0xbebe0`, inner `0xbffe0`): reads
//!     caller's 4-byte `cbSize` (`0x14` or `0x18`, else
//!     `STATUS_INVALID_PARAMETER`), writes `0x14` at `+0x00` and 4 (`0x14`) or
//!     5 (`0x18`) queue types at `+0x04..+0x14`/`+0x18`.
//!   - `NtQueryCompositionInputQueueAndTransform` (`0x170a0`, `CInputQueue`
//!     `+0x28` at `0x134850`, singleton type 0/1 `+0x28` at `0x17c3f0`):
//!     resolves handle, maps `inputType` `1..=5` to queue slots `0..=4` (other
//!     values yield a zeroed `0x38`-byte queue), writes `0x38`-byte queue info
//!     and `0x40`-byte 4x4 `f32` transform.
//! - Retail x64 `win32kbase.sys` (`10.0.17763`, ImageBase `0x1c0000000`):
//!   - `NtCreateCompositionInputSink` (`0x91370`) /
//!     `NtCreateImplicitCompositionInputSink` (`0x91390`, `0x91418`, `0x9182d`):
//!     proves V2 `0x120`-byte layout (`cbSize`, `viewId`, 5 queues, no flags).
//!   - `NtDuplicateCompositionInputSink` (`0x1810`): resolves handle via
//!     `CompositionInputObject::ResolveHandle` (`0x86840`), creates a duplicate
//!     handle via `CompositionObject::CreateHandle` (`0x923a0`), and writes
//!     8-byte `HANDLE` to `rdx`. (In `26100.863` `0x24f3e0` this entry was
//!     deprecated to `STATUS_NOT_SUPPORTED` in favor of `DuplicateHandle`.)
//!
//! # Documented limits
//! - Strictly single-process, guest-local state: there is no external `dwm.exe`
//!   compositor or cross-process session, so `NtDuplicateCompositionInputSink`,
//!   `NtQueryCompositionInputSink`, and
//!   `NtQueryCompositionInputQueueAndTransform` accept calls from the guest
//!   process directly without requiring a separate DWM process token.
//! - `NtDuplicateCompositionInputSink` implements the live Windows 10 `17763`
//!   duplication semantics (`0x1810`) rather than Windows 11 `26100`'s
//!   deprecation stub (`STATUS_NOT_SUPPORTED`); Win32 `DuplicateHandle`,
//!   `CloseHandle`, and `NtClose` also interoperate directly via
//!   `crate::handles`.
//! - The 4x4 transform initializes to identity (`CInputSink` ctor `0xc2a67`).
//!   Updates use the 26100 ABI, not the padded 19041 record.

use crate::handles::{self, KObject};
use crate::kernel32::guest::{self, OutputBatch};
use crate::kernel32::{memory, process};
use crate::misc::dcomp::{
    COMPOSITIONOBJECT_ALL_ACCESS as ALL, COMPOSITIONOBJECT_READ as READ,
    COMPOSITIONOBJECT_WRITE as WRITE,
};
use crate::ntdll::{
    NtClose, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::thread::defer_lock;
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::window;
use std::any::Any;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// V1 `COMPOSITION_INPUT_SINK` size: `cbSize` + `viewId` + 4 queues (`0xe8`).
const COMPOSITION_INPUT_SINK_V1_SIZE: usize = 0xe8;
/// V2 `COMPOSITION_INPUT_SINK` size (Win10 17763): + 5th queue (`0x120`).
const COMPOSITION_INPUT_SINK_V2_SIZE: usize = 0x120;
/// V3 `COMPOSITION_INPUT_SINK` size (Win11 26100): + `flags` + pad (`0x128`).
const COMPOSITION_INPUT_SINK_V3_SIZE: usize = 0x128;

const COMPOSITION_INPUT_QUEUE_SIZE: usize = 0x38;
const COMPOSITION_INPUT_QUEUE_PAYLOAD_LEN: usize = 0x28;
const COMPOSITION_INPUT_QUEUE_SLOTS: usize = 5;

const COMPOSITION_INPUT_QUERY_V1_SIZE: usize = 0x14;
const COMPOSITION_INPUT_QUERY_V2_SIZE: usize = 0x18;
const COMPOSITION_TRANSFORM_SIZE: usize = 0x40;

const COMPOSITION_INPUT_FLAG_IMPLICIT: u32 = 0x1;

const CIQ_NONE: u32 = 0;
const CIQ_MESSAGE: u32 = 1;
const CIQ_WINDOW: u32 = 2;
const CIQ_COREMESSAGING: u32 = 3;

const IDENTITY_TRANSFORM: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

#[derive(Clone)]
enum InputQueue {
    None,
    Message,
    Window {
        queue_type: u32,
        hwnd: u64,
        window: Weak<window::Window>,
        payload: [u8; COMPOSITION_INPUT_QUEUE_PAYLOAD_LEN],
    },
}

impl InputQueue {
    fn queue_type(&self) -> u32 {
        match self {
            Self::None => CIQ_NONE,
            Self::Message => CIQ_MESSAGE,
            Self::Window { queue_type, .. } => *queue_type,
        }
    }

    fn encode(&self) -> [u8; COMPOSITION_INPUT_QUEUE_SIZE] {
        let mut out = [0u8; COMPOSITION_INPUT_QUEUE_SIZE];
        match self {
            Self::None => {}
            Self::Message => {
                out[0x00..0x04].copy_from_slice(&CIQ_MESSAGE.to_le_bytes());
            }
            Self::Window {
                queue_type,
                hwnd,
                payload,
                ..
            } => {
                out[0x00..0x04].copy_from_slice(&queue_type.to_le_bytes());
                out[0x08..0x10].copy_from_slice(&hwnd.to_le_bytes());
                out[0x10..0x38].copy_from_slice(payload);
            }
        }
        out
    }
}

pub(super) struct CompositionInputSinkObject {
    pub(super) luid: u64,
    pub(super) view_id: u32,
    flags: u32,
    handles: AtomicU32,
    state: Mutex<SinkState>,
}

struct SinkState {
    queues: [InputQueue; COMPOSITION_INPUT_QUEUE_SLOTS],
    transform: [f32; 16],
}

impl CompositionInputSinkObject {
    pub(super) fn transform(&self) -> [f32; 16] {
        defer_lock(&self.state).transform
    }

    // Capture identities when the queue is created, not when a visual or
    // palm zone is registered. Never take a window lock under the queue lock.
    pub(super) fn windows(&self) -> impl Iterator<Item = (usize, Weak<window::Window>)> {
        let entries = defer_lock(&self.state).queues
            .each_ref().map(|queue| match queue {
                InputQueue::Window { hwnd, window, .. } => Some((*hwnd as usize, window.clone())),
                _ => None,
            });
        entries.into_iter().flatten()
    }

    fn snapshot(&self) -> ([InputQueue; COMPOSITION_INPUT_QUEUE_SLOTS], [f32; 16]) {
        let (mut queues, transform) = {
            let state = defer_lock(&self.state);
            (state.queues.clone(), state.transform)
        };
        for queue in &mut queues {
            if let InputQueue::Window { hwnd, window, .. } = queue {
                if !window::get(*hwnd as usize).is_some_and(|w| {
                    Arc::as_ptr(&w) == window.as_ptr() && !w.data().destroying
                }) {
                    *queue = InputQueue::None;
                }
            }
        }
        (queues, transform)
    }
}

struct SinkGrant {
    object: Arc<CompositionInputSinkObject>,
    access: u32,
}

// 26100.863 sc_CompositionRights, RVA 2784d0.
pub(crate) const SINK_MAPPING: [u32; 4] = [0x20001, 0x20002, 0x20000, 0xf0003];

impl KObject for SinkGrant {
    fn on_handle_open(&self) {
        self.object.handles.fetch_add(1, Ordering::Relaxed);
    }

    fn on_handle_close(&self) {
        self.object.handles.fetch_sub(1, Ordering::Relaxed);
    }

    fn type_name(&self) -> &'static str {
        "CompositionInputSink"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) fn duplicate_sink_grant(
    owner: Arc<dyn KObject>,
    access: u32,
) -> Result<Arc<dyn KObject>, crate::kernel32::threads::DuplicateError> {
    let Some(grant) = owner.as_any().downcast_ref::<SinkGrant>() else {
        return Ok(owner);
    };
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    let mut mapped = access & !(0xf000_0000 | MAXIMUM_ALLOWED);
    for (i, rights) in SINK_MAPPING.iter().enumerate() {
        if access & (0x8000_0000 >> i) != 0 {
            mapped |= rights;
        }
    }
    if mapped & !grant.access != 0 {
        return Err(crate::kernel32::threads::DuplicateError::AccessDenied);
    }
    if access & MAXIMUM_ALLOWED != 0 || mapped == grant.access {
        return Ok(owner);
    }
    Ok(Arc::new(SinkGrant { object: grant.object.clone(), access: mapped }))
}

pub(crate) fn sink_identity(owner: &dyn KObject) -> Option<usize> {
    let grant = owner.as_any().downcast_ref::<SinkGrant>()?;
    Some(Arc::as_ptr(&grant.object) as usize)
}

pub(crate) fn sink_basic_info(owner: &dyn KObject) -> Option<(u32, u32, u32)> {
    let grant = owner.as_any().downcast_ref::<SinkGrant>()?;
    let handles = grant.object.handles.load(Ordering::Relaxed);
    let pointers = handles.max(Arc::strong_count(&grant.object) as u32);
    Some((grant.access, handles, pointers.saturating_add(1)))
}

pub(super) fn resolve_sink_handle(handle: HANDLE) -> Result<Arc<CompositionInputSinkObject>, NTSTATUS> {
    Ok(resolve_grant(handle, READ)?.object.clone())
}

fn resolve_grant(handle: HANDLE, required: u32) -> Result<Arc<SinkGrant>, NTSTATUS> {
    if handle.is_null()
        || handle == handles::CURRENT_PROCESS
        || handle == handles::CURRENT_THREAD
    {
        return Err(STATUS_INVALID_HANDLE);
    }
    if let Some(obj) = handles::get_as::<SinkGrant>(handle) {
        if required & !obj.access != 0 {
            return Err(STATUS_ACCESS_DENIED);
        }
        Ok(obj)
    } else if handles::get(handle).is_some() {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

fn parse_queue_slot(raw: &[u8]) -> Result<InputQueue, NTSTATUS> {
    let queue_type = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    match queue_type {
        CIQ_NONE => Ok(InputQueue::None),
        CIQ_MESSAGE => Ok(InputQueue::Message),
        CIQ_WINDOW | CIQ_COREMESSAGING => {
            let hwnd = u64::from_le_bytes([
                raw[0x08], raw[0x09], raw[0x0a], raw[0x0b], raw[0x0c], raw[0x0d], raw[0x0e],
                raw[0x0f],
            ]);
            // win32kbase.sys 26100 0x1c00c2af0 rejects sign-bit-set low 32-bit HWNDs.
            if (hwnd as u32) & 0x8000_0000 != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let hwnd_usize = usize::try_from(hwnd).map_err(|_| STATUS_INVALID_PARAMETER)?;
            let Some(win) = window::get(hwnd_usize) else {
                return Err(STATUS_INVALID_PARAMETER);
            };
            if win.data().destroying {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let mut payload = [0u8; COMPOSITION_INPUT_QUEUE_PAYLOAD_LEN];
            payload.copy_from_slice(&raw[0x10..0x38]);
            if queue_type == CIQ_COREMESSAGING {
                let expected_pid =
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let owner_pid = unsafe { process::GetCurrentProcessId() };
                if expected_pid == 0 || expected_pid != owner_pid {
                    return Err(STATUS_INVALID_PARAMETER);
                }
            }
            Ok(InputQueue::Window {
                queue_type,
                hwnd,
                window: Arc::downgrade(&win),
                payload,
            })
        }
        // Type 4 ("Input delivery requires window") and any type > 4 fail with INVALID_PARAMETER.
        _ => Err(STATUS_INVALID_PARAMETER),
    }
}

fn encode_transform(matrix: &[f32; 16]) -> [u8; COMPOSITION_TRANSFORM_SIZE] {
    let mut out = [0u8; COMPOSITION_TRANSFORM_SIZE];
    for (i, &val) in matrix.iter().enumerate() {
        let off = i * 4;
        out[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }
    out
}

unsafe fn allocate_sink_luid() -> Result<u64, NTSTATUS> {
    let mut luid = 0u64;
    if crate::advapi32::AllocateLocallyUniqueId(&mut luid) == 0 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    Ok(luid)
}

unsafe fn create_sink_impl(
    params: *const u8,
    out_handle: *mut HANDLE,
    implicit: bool,
) -> NTSTATUS {
    if params.is_null() || out_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(params as usize, 4, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut hdr = [0u8; 4];
    if memory::read_guest_io_bytes(params, &mut hdr).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let cb_size = u32::from_le_bytes(hdr) as usize;
    let (slot_count, has_flags) = match cb_size {
        COMPOSITION_INPUT_SINK_V1_SIZE => (4usize, false),
        COMPOSITION_INPUT_SINK_V2_SIZE => (5usize, false),
        COMPOSITION_INPUT_SINK_V3_SIZE => (5usize, true),
        _ => return STATUS_INVALID_PARAMETER,
    };

    if !memory::guest_io_accessible(params as usize, cb_size, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut raw = [0u8; COMPOSITION_INPUT_SINK_V3_SIZE];
    if memory::read_guest_io_bytes(params, &mut raw[..cb_size]).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }

    let Some(output) = OutputBatch::capture([(out_handle as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };

    let mut queues = [const { InputQueue::None }; COMPOSITION_INPUT_QUEUE_SLOTS];
    for (idx, slot) in queues.iter_mut().take(slot_count).enumerate() {
        let start = 0x08 + idx * COMPOSITION_INPUT_QUEUE_SIZE;
        let end = start + COMPOSITION_INPUT_QUEUE_SIZE;
        match parse_queue_slot(&raw[start..end]) {
            Ok(q) => *slot = q,
            Err(status) => return status,
        }
    }

    let view_id = u32::from_le_bytes([raw[0x04], raw[0x05], raw[0x06], raw[0x07]]);
    let mut flags = if has_flags {
        u32::from_le_bytes([raw[0x120], raw[0x121], raw[0x122], raw[0x123]])
    } else {
        0
    };
    if implicit {
        flags |= COMPOSITION_INPUT_FLAG_IMPLICIT;
    }

    let luid = match allocate_sink_luid() {
        Ok(id) => id,
        Err(status) => return status,
    };

    let obj = Arc::new(CompositionInputSinkObject {
        luid,
        view_id,
        flags,
        handles: AtomicU32::new(0),
        state: Mutex::new(SinkState { queues, transform: IDENTITY_TRANSFORM }),
    });
    // KernelCreateCompositionInputSink (c0ce8): DWM requests the two
    // specific rights; other callers request generic read and write.
    let access = if super::dconn::connected_peer().is_some() {
        ALL
    } else {
        SINK_MAPPING[0] | SINK_MAPPING[1]
    };
    publish_sink(Arc::new(SinkGrant { object: obj, access }), output)
}

unsafe fn publish_sink(grant: Arc<SinkGrant>, output: OutputBatch<1>) -> NTSTATUS {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let handle = handles::insert(grant.clone());
    if handle.is_null() {
        return crate::ntdll::STATUS_NO_MEMORY;
    }
    if !output.publish([&(handle as usize).to_le_bytes()]) {
        handles::close_owned(handle, &*grant);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// Creates a guest-local `CompositionInputSink` kernel handle from a V1
/// (`0xe8`), V2 (`0x120`), or V3 (`0x128`) `COMPOSITION_INPUT_SINK` descriptor.
pub unsafe extern "win64" fn NtCreateCompositionInputSink(
    params: *const u8,
    out_handle: *mut HANDLE,
) -> NTSTATUS {
    create_sink_impl(params, out_handle, false)
}

/// Creates an implicit guest-local `CompositionInputSink` kernel handle
/// (forces `flags |= 1` so `NtQueryCompositionInputIsImplicit` reports `TRUE`).
pub unsafe extern "win64" fn NtCreateImplicitCompositionInputSink(
    params: *const u8,
    out_handle: *mut HANDLE,
) -> NTSTATUS {
    create_sink_impl(params, out_handle, true)
}

/// Closes a composition input sink handle (forwarding to `NtClose` per
/// `win32kbase.sys` `0x13aeb0` / `0x9f560`, rejecting `NULL` and pseudo-handles).
pub unsafe extern "win64" fn NtCloseCompositionInputSink(handle: HANDLE) -> NTSTATUS {
    if handle.is_null()
        || handle == handles::CURRENT_PROCESS
        || handle == handles::CURRENT_THREAD
    {
        return STATUS_INVALID_HANDLE;
    }
    NtClose(handle)
}

/// Duplicates a live `CompositionInputSink` handle into a distinct guest handle
/// referencing the same underlying sink object (`win32kbase.sys` `17763`
/// `0x1810`).
pub unsafe extern "win64" fn NtDuplicateCompositionInputSink(
    handle: HANDLE,
    out_handle: *mut HANDLE,
) -> NTSTATUS {
    let grant = match resolve_grant(handle, READ) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let Some(output) = OutputBatch::capture([(out_handle as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    publish_sink(grant, output)
}

/// Win64 win32kbase 26100.863, 0xbe7f0 -> 0xbe954 -> 0xc0790.
/// A descriptor fault precedes mutation. Queue creation failure leaves slot
/// five empty, whereas a LUID copyout fault occurs after replacement.
pub unsafe extern "win64" fn NtCompositionSetDropTarget(
    handle: HANDLE,
    queue: *const u8,
    out_luid: *mut u64,
) -> NTSTATUS {
    if queue.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut raw = [0; COMPOSITION_INPUT_QUEUE_SIZE];
    if !memory::guest_io_accessible(queue as usize, raw.len(), false)
        || memory::read_guest_io_bytes(queue, &mut raw).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let obj = match resolve_grant(handle, WRITE) {
        Ok(grant) => grant.object.clone(),
        Err(status) => return status,
    };
    let parsed = parse_queue_slot(&raw);
    let status = parsed.as_ref().err().copied();
    defer_lock(&obj.state).queues[4] = parsed.unwrap_or(InputQueue::None);
    if let Some(status) = status {
        return status;
    }
    if !out_luid.is_null()
        && (!memory::guest_io_accessible(out_luid as usize, 8, true)
            || memory::write_guest_io_bytes(out_luid.cast(), &obj.luid.to_le_bytes()).is_err())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// Queries whether a `CompositionInputSink` was created as implicit (`flags & 1`),
/// writing a 4-byte `BOOL` (`0` or `1`) to `out_is_implicit`.
pub unsafe extern "win64" fn NtQueryCompositionInputIsImplicit(
    handle: HANDLE,
    out_is_implicit: *mut u32,
) -> NTSTATUS {
    let obj = match resolve_sink_handle(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    if !memory::guest_io_accessible(out_is_implicit as usize, 4, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let val = obj.flags & COMPOSITION_INPUT_FLAG_IMPLICIT;
    match memory::write_guest_io_bytes(out_is_implicit.cast(), &val.to_le_bytes()) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

/// Queries the 8-byte locally unique identifier (`LUID`) assigned to a live
/// `CompositionInputSink` handle.
pub unsafe extern "win64" fn NtQueryCompositionInputSinkLuid(
    handle: HANDLE,
    out_luid: *mut u64,
) -> NTSTATUS {
    let obj = match resolve_sink_handle(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    if !memory::guest_io_accessible(out_luid as usize, 8, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    match memory::write_guest_io_bytes(out_luid.cast(), &obj.luid.to_le_bytes()) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

/// Queries the caller-supplied 4-byte `ViewInstanceId` stored on a live
/// `CompositionInputSink` handle.
pub unsafe extern "win64" fn NtQueryCompositionInputSinkViewId(
    handle: HANDLE,
    out_view_id: *mut u32,
) -> NTSTATUS {
    let obj = match resolve_sink_handle(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    if !memory::guest_io_accessible(out_view_id as usize, 4, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    match memory::write_guest_io_bytes(out_view_id.cast(), &obj.view_id.to_le_bytes()) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

/// Queries the configured input queue types of a `CompositionInputSink` into a
/// caller-sized `COMPOSITION_INPUT_SINK_QUERY` (`cbSize == 0x14` for 4 slots or
/// `0x18` for 5 slots; writes `0x14` to `+0x00` per `win32kbase.sys` `0xbffe0` /
/// `0x83af2`).
pub unsafe extern "win64" fn NtQueryCompositionInputSink(
    handle: HANDLE,
    out_query: *mut u8,
) -> NTSTATUS {
    if !memory::guest_io_accessible(out_query as usize, 4, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut hdr = [0u8; 4];
    if memory::read_guest_io_bytes(out_query, &mut hdr).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let cb_size = u32::from_le_bytes(hdr) as usize;
    if cb_size != COMPOSITION_INPUT_QUERY_V1_SIZE && cb_size != COMPOSITION_INPUT_QUERY_V2_SIZE {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(out_query as usize, cb_size, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let obj = match resolve_sink_handle(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };

    let mut resp = [0u8; COMPOSITION_INPUT_QUERY_V2_SIZE];
    resp[0x00..0x04].copy_from_slice(&(COMPOSITION_INPUT_QUERY_V1_SIZE as u32).to_le_bytes());
    for (idx, q) in obj.snapshot().0.iter().enumerate() {
        let off = 0x04 + idx * 4;
        resp[off..off + 4].copy_from_slice(&q.queue_type().to_le_bytes());
    }

    match memory::write_guest_io_bytes(out_query, &resp[..cb_size]) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

/// Queries the `0x38`-byte `COMPOSITION_INPUT_QUEUE` descriptor for
/// `input_type` (`1..=5`, or zeroed for other values per `win32kbase.sys`
/// `0x171e7` / `0x36020`) and the `0x40`-byte 4x4 `f32` transform matrix.
pub unsafe extern "win64" fn NtQueryCompositionInputQueueAndTransform(
    handle: HANDLE,
    input_type: u32,
    out_queue: *mut u8,
    out_transform: *mut u8,
) -> NTSTATUS {
    let obj = match resolve_sink_handle(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let Some(output) = OutputBatch::capture([
        (out_queue as usize, COMPOSITION_INPUT_QUEUE_SIZE),
        (out_transform as usize, COMPOSITION_TRANSFORM_SIZE),
    ]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let (queues, transform) = obj.snapshot();
    let queue_bytes = match input_type {
        1..=5 => queues[(input_type - 1) as usize].encode(),
        _ => [0u8; COMPOSITION_INPUT_QUEUE_SIZE],
    };
    if !output.publish([&queue_bytes, &encode_transform(&transform)]) {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// win32kbase 26100.863, RVA 15ca0. Each record commits separately.
/// A later probe or handle failure leaves earlier transforms in effect.
pub unsafe extern "win64" fn NtUpdateInputSinkTransforms(entries: *const u8, count: u32) -> NTSTATUS {
    let Some(peer) = super::dconn::PeerLease::capture() else {
        return STATUS_ACCESS_DENIED;
    };
    for i in 0..count as usize {
        let Some(addr) = (entries as usize).checked_add(i * 0x48) else {
            return STATUS_ACCESS_VIOLATION;
        };
        let Ok(record) = guest::read::<0x48>(addr as *const u8) else {
            return STATUS_ACCESS_VIOLATION;
        };
        let handle = usize::from_le_bytes(record[..8].try_into().unwrap()) as HANDLE;
        let sink = match resolve_grant(handle, WRITE) {
            Ok(grant) => grant,
            Err(status) => return status,
        };
        let transform = std::array::from_fn(|index| {
            let start = 8 + index * 4;
            f32::from_le_bytes(record[start..start + 4].try_into().unwrap())
        });
        let Some(_session) = peer.lock() else { return STATUS_ACCESS_DENIED };
        defer_lock(&sink.object.state).transform = transform;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, DuplicateHandle, SetHandleInformation,
    };
    use crate::teb;
    use crate::types::{FALSE, HWND, LPCWSTR, TRUE};
    use crate::user32::{class, cursor, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const STATUS_HANDLE_NOT_CLOSABLE: NTSTATUS = 0xC000_0235u32 as i32;
    const DUPLICATE_SAME_ACCESS: u32 = 0x2;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[test]
    fn transform_update_keeps_prior_entries_and_checks_grants_and_peer_generation() {
        use super::super::dconn::{NtDCompositionCreateConnection, NtDCompositionDestroyConnection, PeerLease};
        unsafe {
            let mut descriptor = [0; COMPOSITION_INPUT_SINK_V3_SIZE];
            descriptor[..4].copy_from_slice(&(COMPOSITION_INPUT_SINK_V3_SIZE as u32).to_le_bytes());
            let (mut sink, mut alias, mut conn) = (null_mut(), null_mut(), null_mut());
            assert_eq!(NtCreateCompositionInputSink(descriptor.as_ptr(), &mut sink), STATUS_SUCCESS);
            assert_eq!(NtUpdateInputSinkTransforms(null(), 0), STATUS_ACCESS_DENIED);
            assert_eq!(NtDCompositionCreateConnection(TRUE, null_mut(), &mut conn), STATUS_SUCCESS);
            let peer = PeerLease::capture().unwrap();
            assert_ne!(DuplicateHandle(handles::CURRENT_PROCESS, sink, handles::CURRENT_PROCESS,
                &mut alias, 0x8000_0000, FALSE, 0), FALSE);
            assert_eq!(sink_basic_info(&*handles::get(alias).unwrap()).unwrap().0, 0x20001);
            assert_eq!(crate::ntdll::NtCompareObjects(sink, alias), STATUS_SUCCESS);
            let mut records = [0; 0x90];
            write_u64_le(&mut records, 0, sink as u64);
            write_u64_le(&mut records, 0x48, alias as u64);
            let mut matrix = IDENTITY_TRANSFORM;
            matrix[12] = 24.5;
            matrix[13] = -7.25;
            records[8..0x48].copy_from_slice(&encode_transform(&matrix));
            assert_eq!(NtUpdateInputSinkTransforms(records.as_ptr(), 2), STATUS_ACCESS_DENIED);
            assert_eq!(resolve_sink_handle(alias).unwrap().transform(), matrix);
            let mut denied = null_mut();
            assert_eq!(DuplicateHandle(handles::CURRENT_PROCESS, alias, handles::CURRENT_PROCESS,
                &mut denied, ALL, FALSE, 0), FALSE);
            assert_eq!(NtDCompositionDestroyConnection(conn), STATUS_SUCCESS);
            assert_eq!(NtDCompositionCreateConnection(TRUE, null_mut(), &mut conn), STATUS_SUCCESS);
            assert!(peer.lock().is_none());
            assert_eq!(NtDCompositionDestroyConnection(conn), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(alias), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP,
            16,
            16,
            120,
            80,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u64_le(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn read_u64_le(buf: &[u8], off: usize) -> u64 {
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

    fn set_slot(buf: &mut [u8], slot: usize, queue_type: u32, hwnd: HWND, payload: &[u8; 0x28]) {
        let base = 0x08 + slot * COMPOSITION_INPUT_QUEUE_SIZE;
        write_u32_le(buf, base, queue_type);
        write_u32_le(buf, base + 4, 0xdead_beef); // padding ignored on query
        write_u64_le(buf, base + 0x08, hwnd as usize as u64);
        buf[base + 0x10..base + 0x38].copy_from_slice(payload);
    }

    fn assert_identity_transform(buf: &[u8]) {
        assert_eq!(buf.len(), COMPOSITION_TRANSFORM_SIZE);
        for (i, &expected) in IDENTITY_TRANSFORM.iter().enumerate() {
            let bits = read_u32_le(buf, i * 4);
            assert_eq!(bits, expected.to_bits(), "matrix element {i}");
        }
    }

    #[test]
    fn create_v1_v2_v3_and_query_round_trips_real_windows_and_preserves_last_error() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w1 = make_window("sink68_rt_w1");
            let w2 = make_window("sink68_rt_w2");
            assert!(!w1.is_null() && !w2.is_null());
            let pid = process::GetCurrentProcessId();

            let mut v3 = [0u8; COMPOSITION_INPUT_SINK_V3_SIZE];
            write_u32_le(&mut v3, 0x00, COMPOSITION_INPUT_SINK_V3_SIZE as u32);
            write_u32_le(&mut v3, 0x04, 0x1234_5678);

            let dirty = [0xeeu8; 0x28];
            let mut p_win = [0u8; 0x28];
            for (i, b) in p_win.iter_mut().enumerate() {
                *b = (0x20 + i) as u8;
            }
            let mut p_core = [0u8; 0x28];
            p_core[0..4].copy_from_slice(&pid.to_le_bytes());
            for (i, b) in p_core[4..].iter_mut().enumerate() {
                *b = (0x80 + i) as u8;
            }
            let mut p_slot4 = [0u8; 0x28];
            for (i, b) in p_slot4.iter_mut().enumerate() {
                *b = (0xc0 + i) as u8;
            }

            // Slot 0 = NONE (dirty tail must not echo), slot 1 = MESSAGE (dirty tail must not echo),
            // slot 2 = WINDOW (w1), slot 3 = COREMESSAGING (w2 + pid), slot 4 = WINDOW (w1).
            set_slot(&mut v3, 0, CIQ_NONE, w1, &dirty);
            set_slot(&mut v3, 1, CIQ_MESSAGE, w2, &dirty);
            set_slot(&mut v3, 2, CIQ_WINDOW, w1, &p_win);
            set_slot(&mut v3, 3, CIQ_COREMESSAGING, w2, &p_core);
            set_slot(&mut v3, 4, CIQ_WINDOW, w1, &p_slot4);
            write_u32_le(&mut v3, 0x120, 0);

            teb::set_last_error(0x6800_0001);
            let mut h_v3: HANDLE = null_mut();
            assert_eq!(NtCreateCompositionInputSink(v3.as_ptr(), &mut h_v3), STATUS_SUCCESS);
            assert!(!h_v3.is_null());
            assert_eq!(teb::last_error(), 0x6800_0001);

            let mut is_imp = 0x5555_5555u32;
            assert_eq!(NtQueryCompositionInputIsImplicit(h_v3, &mut is_imp), STATUS_SUCCESS);
            assert_eq!(is_imp, 0);

            let mut view_id = 0u32;
            assert_eq!(NtQueryCompositionInputSinkViewId(h_v3, &mut view_id), STATUS_SUCCESS);
            assert_eq!(view_id, 0x1234_5678);

            let mut luid_v3 = 0u64;
            assert_eq!(NtQueryCompositionInputSinkLuid(h_v3, &mut luid_v3), STATUS_SUCCESS);
            assert_ne!(luid_v3, 0);

            // V1 query (0x14 bytes) must not overwrite trailing 4 bytes.
            let mut qbuf = [0xa5u8; COMPOSITION_INPUT_QUERY_V2_SIZE];
            write_u32_le(&mut qbuf, 0x00, COMPOSITION_INPUT_QUERY_V1_SIZE as u32);
            assert_eq!(NtQueryCompositionInputSink(h_v3, qbuf.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&qbuf, 0x00), COMPOSITION_INPUT_QUERY_V1_SIZE as u32);
            assert_eq!(read_u32_le(&qbuf, 0x04), CIQ_NONE);
            assert_eq!(read_u32_le(&qbuf, 0x08), CIQ_MESSAGE);
            assert_eq!(read_u32_le(&qbuf, 0x0c), CIQ_WINDOW);
            assert_eq!(read_u32_le(&qbuf, 0x10), CIQ_COREMESSAGING);
            assert_eq!(&qbuf[0x14..0x18], &[0xa5u8; 4]);

            // V2 query (0x18 bytes) writes 0x14 at +0x00 and all 5 slot types.
            write_u32_le(&mut qbuf, 0x00, COMPOSITION_INPUT_QUERY_V2_SIZE as u32);
            assert_eq!(NtQueryCompositionInputSink(h_v3, qbuf.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&qbuf, 0x00), COMPOSITION_INPUT_QUERY_V1_SIZE as u32);
            assert_eq!(read_u32_le(&qbuf, 0x14), CIQ_WINDOW);

            // Queue & transform queries for slots 1..=5 and out-of-range 0/6.
            let mut q_out = [0x77u8; COMPOSITION_INPUT_QUEUE_SIZE];
            let mut xform = [0x88u8; COMPOSITION_TRANSFORM_SIZE];

            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    1,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(q_out, [0u8; COMPOSITION_INPUT_QUEUE_SIZE]);
            assert_identity_transform(&xform);

            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    2,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(read_u32_le(&q_out, 0x00), CIQ_MESSAGE);
            assert!(q_out[0x04..].iter().all(|&b| b == 0));
            assert_identity_transform(&xform);

            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    3,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(read_u32_le(&q_out, 0x00), CIQ_WINDOW);
            assert_eq!(read_u32_le(&q_out, 0x04), 0);
            assert_eq!(read_u64_le(&q_out, 0x08), w1 as usize as u64);
            assert_eq!(&q_out[0x10..0x38], &p_win);
            assert_identity_transform(&xform);

            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    4,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(read_u32_le(&q_out, 0x00), CIQ_COREMESSAGING);
            assert_eq!(read_u64_le(&q_out, 0x08), w2 as usize as u64);
            assert_eq!(&q_out[0x10..0x38], &p_core);

            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    5,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(read_u32_le(&q_out, 0x00), CIQ_WINDOW);
            assert_eq!(read_u64_le(&q_out, 0x08), w1 as usize as u64);
            assert_eq!(&q_out[0x10..0x38], &p_slot4);

            // Out-of-range input_type returns zeroed queue + identity transform (26100 0x173b6).
            q_out.fill(0xcc);
            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    0,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(q_out, [0u8; COMPOSITION_INPUT_QUEUE_SIZE]);
            assert_identity_transform(&xform);

            q_out.fill(0xdd);
            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    h_v3,
                    6,
                    q_out.as_mut_ptr(),
                    xform.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(q_out, [0u8; COMPOSITION_INPUT_QUEUE_SIZE]);
            assert_identity_transform(&xform);

            // V1 (0xe8) implicit sink: slot 4 defaults to NONE, IsImplicit == 1, unique LUID.
            let mut v1 = [0u8; COMPOSITION_INPUT_SINK_V1_SIZE];
            write_u32_le(&mut v1, 0x00, COMPOSITION_INPUT_SINK_V1_SIZE as u32);
            write_u32_le(&mut v1, 0x04, 0x0000_0042);
            set_slot(&mut v1, 0, CIQ_WINDOW, w1, &p_win);
            let mut h_imp: HANDLE = null_mut();
            assert_eq!(
                NtCreateImplicitCompositionInputSink(v1.as_ptr(), &mut h_imp),
                STATUS_SUCCESS
            );
            assert_ne!(h_imp, h_v3);
            assert_eq!(NtQueryCompositionInputIsImplicit(h_imp, &mut is_imp), STATUS_SUCCESS);
            assert_eq!(is_imp, 1);
            assert_eq!(NtQueryCompositionInputSinkViewId(h_imp, &mut view_id), STATUS_SUCCESS);
            assert_eq!(view_id, 0x42);
            let mut luid_imp = 0u64;
            assert_eq!(NtQueryCompositionInputSinkLuid(h_imp, &mut luid_imp), STATUS_SUCCESS);
            assert_ne!(luid_imp, 0);
            assert_ne!(luid_imp, luid_v3);
            write_u32_le(&mut qbuf, 0x00, COMPOSITION_INPUT_QUERY_V2_SIZE as u32);
            assert_eq!(NtQueryCompositionInputSink(h_imp, qbuf.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&qbuf, 0x04), CIQ_WINDOW);
            assert_eq!(read_u32_le(&qbuf, 0x14), CIQ_NONE);

            // V2 (0x120) explicit sink preserves slot 4 and reports IsImplicit == 0.
            let mut v2 = [0u8; COMPOSITION_INPUT_SINK_V2_SIZE];
            write_u32_le(&mut v2, 0x00, COMPOSITION_INPUT_SINK_V2_SIZE as u32);
            write_u32_le(&mut v2, 0x04, 0x0000_0099);
            set_slot(&mut v2, 4, CIQ_MESSAGE, null_mut(), &dirty);
            let mut h_v2: HANDLE = null_mut();
            assert_eq!(NtCreateCompositionInputSink(v2.as_ptr(), &mut h_v2), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionInputIsImplicit(h_v2, &mut is_imp), STATUS_SUCCESS);
            assert_eq!(is_imp, 0);
            write_u32_le(&mut qbuf, 0x00, COMPOSITION_INPUT_QUERY_V2_SIZE as u32);
            assert_eq!(NtQueryCompositionInputSink(h_v2, qbuf.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&qbuf, 0x14), CIQ_MESSAGE);

            // V3 with caller flags bit 0 set via NtCreateCompositionInputSink reports IsImplicit == 1.
            write_u32_le(&mut v3, 0x120, COMPOSITION_INPUT_FLAG_IMPLICIT);
            let mut h_v3_flag: HANDLE = null_mut();
            assert_eq!(NtCreateCompositionInputSink(v3.as_ptr(), &mut h_v3_flag), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionInputIsImplicit(h_v3_flag, &mut is_imp), STATUS_SUCCESS);
            assert_eq!(is_imp, 1);

            assert_eq!(teb::last_error(), 0x6800_0001);

            assert_eq!(NtCloseCompositionInputSink(h_v3_flag), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h_v2), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h_imp), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h_v3), STATUS_SUCCESS);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
        }
    }

    #[test]
    fn duplicate_close_handle_interop_and_protected_handle_lifetime() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w = make_window("sink68_dup_w");
            assert!(!w.is_null());

            let mut v3 = [0u8; COMPOSITION_INPUT_SINK_V3_SIZE];
            write_u32_le(&mut v3, 0x00, COMPOSITION_INPUT_SINK_V3_SIZE as u32);
            write_u32_le(&mut v3, 0x04, 0x0bad_c0de);
            let payload = [0x5au8; 0x28];
            set_slot(&mut v3, 0, CIQ_WINDOW, w, &payload);

            let mut h1: HANDLE = null_mut();
            assert_eq!(
                NtCreateImplicitCompositionInputSink(v3.as_ptr(), &mut h1),
                STATUS_SUCCESS
            );
            let mut luid1 = 0u64;
            assert_eq!(NtQueryCompositionInputSinkLuid(h1, &mut luid1), STATUS_SUCCESS);

            // Duplicate via NtDuplicateCompositionInputSink AND Win32 DuplicateHandle.
            let mut h2: HANDLE = null_mut();
            assert_eq!(NtDuplicateCompositionInputSink(h1, &mut h2), STATUS_SUCCESS);
            assert!(!h2.is_null() && h2 != h1);

            let mut h3: HANDLE = null_mut();
            assert_eq!(
                DuplicateHandle(
                    handles::CURRENT_PROCESS,
                    h1,
                    handles::CURRENT_PROCESS,
                    &mut h3,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ),
                TRUE
            );
            assert!(!h3.is_null() && h3 != h1 && h3 != h2);

            let mut luid2 = 0u64;
            let mut luid3 = 0u64;
            let mut view2 = 0u32;
            let mut imp3 = 0u32;
            assert_eq!(NtQueryCompositionInputSinkLuid(h2, &mut luid2), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionInputSinkLuid(h3, &mut luid3), STATUS_SUCCESS);
            assert_eq!(luid1, luid2);
            assert_eq!(luid1, luid3);
            assert_eq!(NtQueryCompositionInputSinkViewId(h2, &mut view2), STATUS_SUCCESS);
            assert_eq!(view2, 0x0bad_c0de);
            assert_eq!(NtQueryCompositionInputIsImplicit(h3, &mut imp3), STATUS_SUCCESS);
            assert_eq!(imp3, 1);

            // Closing h1 invalidates h1 while h2 and h3 stay live.
            teb::set_last_error(0x6800_0002);
            assert_eq!(NtCloseCompositionInputSink(h1), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h1), STATUS_INVALID_HANDLE);
            assert_eq!(NtQueryCompositionInputSinkLuid(h1, &mut luid2), STATUS_INVALID_HANDLE);
            assert_eq!(teb::last_error(), 0x6800_0002);

            // Protect h2 from close: NtCloseCompositionInputSink must return STATUS_HANDLE_NOT_CLOSABLE.
            assert_eq!(
                SetHandleInformation(
                    h2,
                    handles::HANDLE_FLAG_PROTECT_FROM_CLOSE,
                    handles::HANDLE_FLAG_PROTECT_FROM_CLOSE,
                ),
                TRUE
            );
            assert_eq!(NtCloseCompositionInputSink(h2), STATUS_HANDLE_NOT_CLOSABLE);
            assert_eq!(NtQueryCompositionInputSinkLuid(h2, &mut luid2), STATUS_SUCCESS);
            assert_eq!(luid2, luid1);

            assert_eq!(
                SetHandleInformation(h2, handles::HANDLE_FLAG_PROTECT_FROM_CLOSE, 0),
                TRUE
            );
            assert_eq!(NtCloseCompositionInputSink(h2), STATUS_SUCCESS);

            // h3 closes cleanly via Win32 CloseHandle.
            assert_eq!(CloseHandle(h3), TRUE);
            assert_eq!(NtQueryCompositionInputSinkViewId(h3, &mut view2), STATUS_INVALID_HANDLE);

            assert_eq!(window::DestroyWindow(w), TRUE);
        }
    }

    #[test]
    fn validation_unaligned_io_readonly_pages_and_negative_paths() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w_live = make_window("sink68_neg_live");
            let w_dead = make_window("sink68_neg_dead");
            assert!(!w_live.is_null() && !w_dead.is_null());
            assert_eq!(window::DestroyWindow(w_dead), TRUE);
            let pid = process::GetCurrentProcessId();

            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            let ro_page = memory::VirtualAlloc(null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro_page, 0x1000, PAGE_READONLY, &mut old_prot), TRUE);

            let mut h_sentinel: HANDLE = 0x1122_3344usize as HANDLE;
            let mut valid_v3 = [0u8; COMPOSITION_INPUT_SINK_V3_SIZE];
            write_u32_le(&mut valid_v3, 0x00, COMPOSITION_INPUT_SINK_V3_SIZE as u32);
            write_u32_le(&mut valid_v3, 0x04, 0x7777_8888);
            let payload = [0x33u8; 0x28];
            set_slot(&mut valid_v3, 0, CIQ_WINDOW, w_live, &payload);

            teb::set_last_error(0x6800_0003);

            // Null & invalid pointer checks on Create.
            assert_eq!(NtCreateCompositionInputSink(null(), &mut h_sentinel), STATUS_INVALID_PARAMETER);
            assert_eq!(NtCreateCompositionInputSink(valid_v3.as_ptr(), null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtCreateCompositionInputSink(0x10usize as *const u8, &mut h_sentinel),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtCreateCompositionInputSink(valid_v3.as_ptr(), ro_page.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(h_sentinel, 0x1122_3344usize as HANDLE);

            // Bad cbSize values.
            for bad_size in [0u32, 4, 0xe4, 0x100, 0x124, 0x200] {
                let mut bad = valid_v3;
                write_u32_le(&mut bad, 0x00, bad_size);
                assert_eq!(
                    NtCreateCompositionInputSink(bad.as_ptr(), &mut h_sentinel),
                    STATUS_INVALID_PARAMETER
                );
            }

            // Invalid queue types (4 and 5) and invalid HWNDs / mismatched PID.
            for bad_type in [4u32, 5, u32::MAX] {
                let mut bad = valid_v3;
                set_slot(&mut bad, 1, bad_type, w_live, &payload);
                assert_eq!(
                    NtCreateCompositionInputSink(bad.as_ptr(), &mut h_sentinel),
                    STATUS_INVALID_PARAMETER
                );
            }
            for bad_hwnd in [
                null_mut(),
                w_dead,
                0x8000_0004usize as HWND,
                0x007f_fffcu32 as usize as HWND,
            ] {
                let mut bad = valid_v3;
                set_slot(&mut bad, 1, CIQ_WINDOW, bad_hwnd, &payload);
                assert_eq!(
                    NtCreateCompositionInputSink(bad.as_ptr(), &mut h_sentinel),
                    STATUS_INVALID_PARAMETER
                );
            }
            for bad_pid in [0u32, pid ^ 1] {
                let mut bad = valid_v3;
                let mut p_bad = [0u8; 0x28];
                p_bad[0..4].copy_from_slice(&bad_pid.to_le_bytes());
                set_slot(&mut bad, 2, CIQ_COREMESSAGING, w_live, &p_bad);
                assert_eq!(
                    NtCreateCompositionInputSink(bad.as_ptr(), &mut h_sentinel),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(h_sentinel, 0x1122_3344usize as HANDLE);

            // Create via unaligned input and unaligned output handle buffers.
            let mut unaligned_in = vec![0x99u8; COMPOSITION_INPUT_SINK_V3_SIZE + 2];
            unaligned_in[1..1 + COMPOSITION_INPUT_SINK_V3_SIZE].copy_from_slice(&valid_v3);
            let mut unaligned_h = [0xabu8; 10];
            assert_eq!(
                NtCreateCompositionInputSink(
                    unaligned_in.as_ptr().add(1),
                    unaligned_h.as_mut_ptr().add(1).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(unaligned_h[0], 0xab);
            assert_eq!(unaligned_h[9], 0xab);
            let sink = read_u64_le(&unaligned_h, 1) as usize as HANDLE;
            assert!(!sink.is_null());

            // Unaligned query outputs with guard bytes.
            let mut u4 = [0xcdu8; 6];
            let mut u8 = [0xefu8; 10];
            let mut uq = [0x5au8; COMPOSITION_INPUT_QUERY_V2_SIZE + 2];
            let mut uqueue = [0x6bu8; COMPOSITION_INPUT_QUEUE_SIZE + 2];
            let mut uxform = [0x7cu8; COMPOSITION_TRANSFORM_SIZE + 2];

            assert_eq!(NtQueryCompositionInputIsImplicit(sink, u4.as_mut_ptr().add(1).cast()), STATUS_SUCCESS);
            assert_eq!(u4[0], 0xcd);
            assert_eq!(u4[5], 0xcd);
            assert_eq!(read_u32_le(&u4, 1), 0);

            assert_eq!(NtQueryCompositionInputSinkViewId(sink, u4.as_mut_ptr().add(1).cast()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&u4, 1), 0x7777_8888);

            assert_eq!(NtQueryCompositionInputSinkLuid(sink, u8.as_mut_ptr().add(1).cast()), STATUS_SUCCESS);
            assert_eq!(u8[0], 0xef);
            assert_eq!(u8[9], 0xef);
            assert_ne!(read_u64_le(&u8, 1), 0);

            write_u32_le(&mut uq, 1, COMPOSITION_INPUT_QUERY_V2_SIZE as u32);
            assert_eq!(NtQueryCompositionInputSink(sink, uq.as_mut_ptr().add(1)), STATUS_SUCCESS);
            assert_eq!(uq[0], 0x5a);
            assert_eq!(uq[COMPOSITION_INPUT_QUERY_V2_SIZE + 1], 0x5a);
            assert_eq!(read_u32_le(&uq, 1), COMPOSITION_INPUT_QUERY_V1_SIZE as u32);
            assert_eq!(read_u32_le(&uq, 5), CIQ_WINDOW);

            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(
                    sink,
                    1,
                    uqueue.as_mut_ptr().add(1),
                    uxform.as_mut_ptr().add(1)
                ),
                STATUS_SUCCESS
            );
            assert_eq!(uqueue[0], 0x6b);
            assert_eq!(uqueue[COMPOSITION_INPUT_QUEUE_SIZE + 1], 0x6b);
            assert_eq!(uxform[0], 0x7c);
            assert_eq!(uxform[COMPOSITION_TRANSFORM_SIZE + 1], 0x7c);
            assert_eq!(read_u64_le(&uqueue, 1 + 0x08), w_live as usize as u64);
            assert_identity_transform(&uxform[1..1 + COMPOSITION_TRANSFORM_SIZE]);

            // Foreign Event handle -> STATUS_OBJECT_TYPE_MISMATCH on duplicate & all queries.
            let mut dup_out: HANDLE = null_mut();
            let mut d32 = 0u32;
            let mut d64 = 0u64;
            let mut q24 = [0u8; COMPOSITION_INPUT_QUERY_V2_SIZE];
            write_u32_le(&mut q24, 0, COMPOSITION_INPUT_QUERY_V2_SIZE as u32);
            let mut q56 = [0u8; COMPOSITION_INPUT_QUEUE_SIZE];
            let mut x64 = [0u8; COMPOSITION_TRANSFORM_SIZE];
            assert_eq!(NtDuplicateCompositionInputSink(ev, &mut dup_out), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(NtQueryCompositionInputIsImplicit(ev, &mut d32), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(NtQueryCompositionInputSinkLuid(ev, &mut d64), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(NtQueryCompositionInputSinkViewId(ev, &mut d32), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(NtQueryCompositionInputSink(ev, q24.as_mut_ptr()), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(ev, 1, q56.as_mut_ptr(), x64.as_mut_ptr()),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Pseudo-handles & NULL -> STATUS_INVALID_HANDLE.
            for bad_h in [null_mut(), handles::CURRENT_PROCESS, handles::CURRENT_THREAD] {
                assert_eq!(NtCloseCompositionInputSink(bad_h), STATUS_INVALID_HANDLE);
                assert_eq!(NtDuplicateCompositionInputSink(bad_h, &mut dup_out), STATUS_INVALID_HANDLE);
                assert_eq!(NtQueryCompositionInputIsImplicit(bad_h, &mut d32), STATUS_INVALID_HANDLE);
                assert_eq!(NtQueryCompositionInputSinkLuid(bad_h, &mut d64), STATUS_INVALID_HANDLE);
                assert_eq!(NtQueryCompositionInputSinkViewId(bad_h, &mut d32), STATUS_INVALID_HANDLE);
                assert_eq!(NtQueryCompositionInputSink(bad_h, q24.as_mut_ptr()), STATUS_INVALID_HANDLE);
                assert_eq!(
                    NtQueryCompositionInputQueueAndTransform(bad_h, 1, q56.as_mut_ptr(), x64.as_mut_ptr()),
                    STATUS_INVALID_HANDLE
                );
            }

            // Read-only / null output buffers -> STATUS_ACCESS_VIOLATION (without mutating live sink).
            assert_eq!(NtDuplicateCompositionInputSink(sink, ro_page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtDuplicateCompositionInputSink(sink, null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtQueryCompositionInputIsImplicit(sink, ro_page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtQueryCompositionInputSinkLuid(sink, ro_page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtQueryCompositionInputSinkViewId(sink, ro_page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtQueryCompositionInputSink(sink, null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(sink, 1, ro_page.cast(), x64.as_mut_ptr()),
                STATUS_ACCESS_VIOLATION
            );
            q56.fill(0x44);
            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(sink, 1, q56.as_mut_ptr(), ro_page.cast()),
                STATUS_ACCESS_VIOLATION
            );
            // Failed transform probe must not have partially written q56.
            assert!(q56.iter().all(|&b| b == 0x44));

            // Bad cbSize on NtQueryCompositionInputSink -> STATUS_INVALID_PARAMETER.
            for bad_qsize in [0u32, 0x10, 0x1c] {
                write_u32_le(&mut q24, 0, bad_qsize);
                assert_eq!(NtQueryCompositionInputSink(sink, q24.as_mut_ptr()), STATUS_INVALID_PARAMETER);
            }

            assert_eq!(teb::last_error(), 0x6800_0003);

            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(memory::VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(w_live), TRUE);
        }
    }
}
