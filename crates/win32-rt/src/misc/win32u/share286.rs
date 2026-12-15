//! Guest-local DirectComposition shared resource handle producer and
//! shared-resource lease/trigger runtime (`win32u.dll`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `NtDCompositionCreateSharedResourceHandle(resource_type: u32, out_handle: *mut HANDLE) -> NTSTATUS`
//!
//! # Connected channel & desktop `CAnimationTrigger` operations
//! - `win32u/batch132.rs` (`NtDCompositionProcessChannelBatchBuffer`):
//!   - `cmd 2` (`CreateResource` with `shared != 0`, `CreateExternalSharedResource` `0xa96fc`)
//!   - `cmd 3` (`OpenSharedResource`, 24B `[cmd, handle, shared_handle_u64, res_type, write_flag]`,
//!     `OpenExternalSharedWriteResource` `0xab6f4` / `OpenExternalSharedReadResource` `0xab7c8`)
//!   - `cmd 9` (`OpenSharedResourceHandle`, 16B `[cmd, handle, out_handle_u64]`,
//!     `CApplicationChannel::OpenSharedResourceHandle` `0x150fa0` -> writes `HANDLE` into section `+8`)
//!   - `cmd 15` (`0x0f`, `SetResourceBufferProperty`, `CLegacyAnimationTriggerMarshaler::SetBufferProperty`
//!     `0x247aa0`, property `0`, 0 or 8 bytes, one-shot bit `0x20`)
//! - `win32u/composition.rs` (`NtDCompositionDuplicateHandleToProcess`, `0x239785..0x2397be`):
//!   duplicates `CompositionObjectType = 1` (`ResourceObject` / shared resources including
//!   desktop `CAnimationTrigger`) and `CompositionObjectType = 3` (`DCompSyncObject`).
//! - `misc/dcomp/trigger283.rs` (`IDCompositionDesktopDevicePartner::OpenSharedResource`):
//!   opens `0x5c` (`CLegacyAnimationTrigger`) handles exported by `batch132` `cmd 9` and shares
//!   exact `SharedTriggerState` identity with `IDCompositionDesktopDevicePartner` / `dwmapi #155`.
//!
//! # Primary factual ABI & semantics evidence (static retail PE/PDB analysis)
//! - Retail x64 Windows 11 `10.0.26100.863` `win32kbase.sys` + `win32kbase_26100.pdb`:
//!   - `NtDCompositionCreateSharedResourceHandle` (RVA `0xab2b0..0xab3af`, `.xdata` SEH
//!     `scope[0] 0xab34c..0xab367` -> handler `0xab367`):
//!     validates `resource_type` FIRST (`0xab2cb..0xab2d0`, `0xab393..0xab3aa`), accepting ONLY
//!     `0x13` (`CCaptureControllerMarshaler`), `0x80` (`CRegionGeometryMarshaler`), and
//!     `0xb5` (`CVisualMarshaler`); all other values (including `0x5c`
//!     `CLegacyAnimationTriggerMarshaler`) return `STATUS_INVALID_PARAMETER` (`0xC000000D`)
//!     without probing `out_handle`. Allocates a `ResourceObject` (`CSharedSystemResource`,
//!     `CompositionObjectType = 1` at `0x13c990`, `CreateSharedResourceObject` `0xabaf4`),
//!     opens a handle with `COMPOSITIONOBJECT_ALL_ACCESS (3)`, and copies out `*out_handle`
//!     under SEH (`0xab367` closes handle and returns `STATUS_INVALID_PARAMETER` on fault).
//!   - `CApplicationChannel::CreateExternalSharedResource` (`0xa96fc`): creates a
//!     `ResourceObject`, acquires single-writer lock (`lock cmpxchg [obj+0x3c], 1`), creates the
//!     write marshaler (`GeneratedCreateSharedWriteMarshaler` `0x9297c`: `0x13`, `0x5c`, `0x80`;
//!     `CHostVisualMarshaler` for `0xb5`), and registers in the channel table (`0x8ea5c`:
//!     handle `0` -> `STATUS_INVALID_PARAMETER`, duplicate -> `STATUS_ACCESS_DENIED`).
//!   - `CApplicationChannel::OpenExternalSharedWriteResource` (`0xab6f4`): resolves handle
//!     (`ResourceObject::ResolveHandle` `0xab91c`: invalid -> `STATUS_INVALID_HANDLE`, wrong
//!     object type -> `STATUS_OBJECT_TYPE_MISMATCH`), checks `[obj+0x24] == res_type`
//!     (`STATUS_INVALID_PARAMETER`), claims exclusive writer lock (`cmpxchg [obj+0x3c] 0 -> 1`,
//!     `STATUS_ACCESS_DENIED` if busy; released to `0` on marshaler release `0x1a03d2`).
//!   - `CApplicationChannel::OpenExternalSharedReadResource` (`0xab7c8`): resolves handle,
//!     checks type (`0xab818`), enforces exclusive single-reader for `0xb5` (`cmpxchg [obj+0x38]
//!     0 -> 2`, `2 -> 3`, `STATUS_ACCESS_DENIED` if busy; `CVisualTargetMarshaler` release
//!     `0xaa702` resets `[obj+0x38] = 2`) and multi-reader for non-`0xb5` (`cmpxchg [obj+0x38]
//!     0 -> 1`, succeeds whenever `[obj+0x38] == 1`).
//!   - `CApplicationChannel::OpenSharedResourceHandle` (`0x150fa0` -> `0x151004`): absent/zero
//!     slot -> `STATUS_ACCESS_DENIED`, non-shared resource -> `STATUS_NOT_SUPPORTED`, shared
//!     resource -> exports a fresh handle to `[cmd+8]` in the channel batch buffer.
//!   - `CLegacyAnimationTriggerMarshaler::SetBufferProperty` (`0x247aa0`): `property_id != 0` ->
//!     `STATUS_INVALID_PARAMETER`, flag `0x20` already set -> `STATUS_ACCESS_DENIED`, `len == 8`
//!     stores QPC timestamp and sets `0x20`, `len == 0` clears and sets `0x20`, other lengths ->
//!     `STATUS_INVALID_PARAMETER`. Read-only marshaler `vtbl+0x110` (`0x1c1d40`) returns
//!     `STATUS_INVALID_PARAMETER`.
//!   - `NtDCompositionDuplicateHandleToProcess` (`0x239785..0x2397be`): resolves
//!     `CompositionObjectType = 1` (`ResourceObject`) and `CompositionObjectType = 3`
//!     (`SynchronizationObject`).
//! - Retail x64 `win32u.dll` syscall stubs:
//!   - `26100`: `NtDCompositionCreateSharedResourceHandle` ord `24`, RVA `0x3650`, syscall `0x111f`.
//!   - `22621`: ord `21`, RVA `0x3880`, syscall `0x111f`.
//!   - `22000`: ord `21`, RVA `0x3760`.
//! - Retail x64 `dcomp.dll` `10.0.17763.592`:
//!   - `IDCompositionDesktopDevicePartner::OpenSharedResource` (`0x61920` -> `0x442e0`) passes
//!     `write_flag = 0` (`xor r8d, r8d`) and `OpenSharedResourceHandle` (`0x1a248`) reads the
//!     exported `HANDLE` back from batch command offset `+8`.
//!
//! # Documented limits
//! - Process-local guest DirectComposition shared resources only; there is no external
//!   `dwm.exe` compositor. The local compositor can pin visuals and region
//!   geometries for historical DWM batches. It does not export a channel census.

use super::dconn;
use crate::handles::{self, KObject};
use crate::kernel32::memory;
use crate::misc::dcomp::trigger283::{self, SharedTriggerState};
use crate::misc::dcomp::{COMPOSITIONOBJECT_ALL_ACCESS as ALL, COMPOSITIONOBJECT_READ as READ, COMPOSITIONOBJECT_WRITE as WRITE};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

/// Win11 `10.0.26100.863` `MIL_RESOURCE_TYPE` values verified in
/// `NtDCompositionCreateSharedResourceHandle` (`0xab2b0`) and
/// `GeneratedCreateSharedWriteMarshaler` (`0x9297c`).
pub(super) const MIL_RESOURCE_TYPE_CAPTURE_CONTROLLER: u32 = 0x13;
pub(super) const MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER: u32 = 0x5c;
pub(super) const MIL_RESOURCE_TYPE_REGION_GEOMETRY: u32 = 0x80;
pub(in crate::misc) const MIL_RESOURCE_TYPE_VISUAL: u32 = 0xb5;
// Channel-created only. 26100.863 GeneratedCreateSharedWriteMarshaler
// 9297c -> 92ba7, CVisualSurfaceMarshaler vtable at 258388. The type
// chain at 2839a0 is bb -> 85 -> bf, not a derived b5 visual.
pub(super) const MIL_RESOURCE_TYPE_VISUAL_SURFACE: u32 = 0xbb;

const MAX_SHARED_RESOURCES: usize = 16_384;

static NEXT_SHARED_RESOURCE_ID: AtomicU64 = AtomicU64::new(1);
static LIVE_SHARED_RESOURCES: AtomicUsize = AtomicUsize::new(0);
static TRIGGER_BRIDGES: LazyLock<Mutex<HashMap<u64, Weak<SharedResourceObject>>>> =
    LazyLock::new(Default::default);

fn try_reserve_shared_slot() -> Result<(), NTSTATUS> {
    let mut cur = LIVE_SHARED_RESOURCES.load(Ordering::Relaxed);
    loop {
        if cur >= MAX_SHARED_RESOURCES {
            return Err(STATUS_NO_MEMORY);
        }
        match LIVE_SHARED_RESOURCES.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return Ok(()),
            Err(observed) => cur = observed,
        }
    }
}

#[inline]
fn guest_writable(ptr: *mut u8, len: usize) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(len).is_some()
        && memory::guest_io_accessible(addr, len, true)
}

/// Kernel-mode `DirectComposition::ResourceObject` (`CSharedSystemResource`,
/// `CompositionObjectType = 1`).
pub(in crate::misc) struct SharedResourceObject {
    id: u64,
    resource_type: u32,
    handles: AtomicU32,
    grants: AtomicU32,
    writer_claimed: AtomicBool,
    read_state: AtomicU32,
    trigger: Option<Arc<SharedTriggerState>>,
}

impl Drop for SharedResourceObject {
    fn drop(&mut self) {
        LIVE_SHARED_RESOURCES.fetch_sub(1, Ordering::Relaxed);
    }
}

impl SharedResourceObject {
    fn alloc(
        resource_type: u32,
        writer_claimed: bool,
        trigger: Option<Arc<SharedTriggerState>>,
    ) -> Result<Arc<Self>, NTSTATUS> {
        try_reserve_shared_slot()?;
        let obj = Arc::new(Self {
            id: NEXT_SHARED_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
            resource_type,
            handles: AtomicU32::new(0),
            grants: AtomicU32::new(0),
            writer_claimed: AtomicBool::new(writer_claimed),
            read_state: AtomicU32::new(0),
            trigger,
        });
        if let Some(trig) = obj.trigger.as_ref() {
            let mut bridges = TRIGGER_BRIDGES.lock().unwrap_or_else(|e| e.into_inner());
            if bridges.len() >= 256 && bridges.len() % 64 == 0 {
                bridges.retain(|_, w| w.strong_count() > 0);
            }
            bridges.insert(trig.id(), Arc::downgrade(&obj));
        }
        Ok(obj)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn resource_type(&self) -> u32 {
        self.resource_type
    }

    pub(in crate::misc) fn trigger_state(&self) -> Option<&Arc<SharedTriggerState>> {
        self.trigger.as_ref()
    }

    /// Exclusive single-writer acquisition (`lock cmpxchg [obj+0x3c], 1`, `0xab744`).
    pub(super) fn try_claim_writer(&self) -> bool {
        self.writer_claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Releases the exclusive writer lease (`[CSharedSystemResource+0x24] = 0`, `0x1a03d2`).
    pub(super) fn release_writer(&self) {
        self.writer_claimed.store(false, Ordering::Release);
    }

    /// Reader acquisition mirroring `OpenExternalSharedReadResource` (`0xab8a6..0xab8df`):
    /// - `0xb5` (`CVisual`): exclusive single reader (`0 -> 2 -> 3` or `2 -> 3`).
    /// - non-`0xb5`: multi-reader (`0 -> 1`, succeeds whenever `state == 1`).
    /// Returns the previous `read_state` on success for exact transactional rollback.
    pub(super) fn try_claim_reader(&self) -> Option<u32> {
        if self.resource_type == MIL_RESOURCE_TYPE_VISUAL {
            let prev_zero = self
                .read_state
                .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
            if self
                .read_state
                .compare_exchange(2, 3, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                Some(if prev_zero { 0 } else { 2 })
            } else {
                None
            }
        } else {
            let prev_zero = self
                .read_state
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
            if self.read_state.load(Ordering::Acquire) == 1 {
                Some(if prev_zero { 0 } else { 1 })
            } else {
                None
            }
        }
    }

    /// Releases the exclusive `0xb5` visual reader slot (`[CSharedSystemResource+0x20] = 2`,
    /// `CVisualTargetMarshaler::ReleaseAllReferences` `0xaa702`).
    pub(super) fn release_reader(&self) {
        if self.resource_type == MIL_RESOURCE_TYPE_VISUAL {
            self.read_state.store(2, Ordering::Release);
        }
    }

    /// Reverts a reader claim during batch copyout-fault rollback.
    pub(super) fn rollback_reader(&self, prev_state: u32) {
        if self.resource_type == MIL_RESOURCE_TYPE_VISUAL {
            self.read_state.store(prev_state, Ordering::Release);
        } else if prev_state == 0 {
            let _ = self
                .read_state
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    /// Exports a fresh kernel handle (`CSharedSystemResource::OpenSharedHandle`, `0x151004`).
    pub(in crate::misc) fn export_handle(self: &Arc<Self>) -> Result<HANDLE, NTSTATUS> {
        self.export_with_access(ALL)
    }

    fn export_with_access(self: &Arc<Self>, access: u32) -> Result<HANDLE, NTSTATUS> {
        let h = handles::insert(grant(self.clone(), access));
        if h.is_null() {
            Err(STATUS_NO_MEMORY)
        } else {
            Ok(h)
        }
    }
}

struct SharedResourceHandle {
    obj: Arc<SharedResourceObject>,
    access: u32,
}

fn grant(obj: Arc<SharedResourceObject>, access: u32) -> Arc<dyn KObject> {
    obj.grants.fetch_add(1, Ordering::Relaxed);
    Arc::new(SharedResourceHandle { obj, access })
}

impl Drop for SharedResourceHandle {
    fn drop(&mut self) {
        self.obj.grants.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn duplicate_grant(
    owner: Arc<dyn KObject>,
    desired: u32,
) -> Result<Arc<dyn KObject>, crate::kernel32::threads::DuplicateError> {
    let Some(source) = owner.as_any().downcast_ref::<SharedResourceHandle>() else {
        return Ok(owner);
    };
    if desired == 0x0200_0000 || desired == source.access {
        return Ok(owner);
    }
    if desired & !source.access != 0 {
        return Err(crate::kernel32::threads::DuplicateError::AccessDenied);
    }
    Ok(grant(source.obj.clone(), desired))
}

pub(crate) fn identity(owner: &dyn KObject) -> Option<usize> {
    let sh = owner.as_any().downcast_ref::<SharedResourceHandle>()?;
    Some(Arc::as_ptr(&sh.obj) as usize)
}

pub(crate) fn basic_info(owner: &dyn KObject) -> Option<(u32, u32, u32)> {
    let sh = owner.as_any().downcast_ref::<SharedResourceHandle>()?;
    // Each grant owns one Arc regardless of how many duplicated handles
    // reference it. Count the live slots instead, plus non-handle references
    // (channel bindings, retained properties, etc.) and this query.
    let handles = sh.obj.handles.load(Ordering::Acquire);
    let refs = (Arc::strong_count(&sh.obj) as u32)
        .saturating_sub(sh.obj.grants.load(Ordering::Relaxed));
    Some((sh.access, handles, refs.saturating_add(handles).saturating_add(1)))
}

/// CreateHandle(access=1) in NtDCompositionGetMaterialProperty. Keep the
/// handle object for identity-checked cleanup if the output is revoked.
pub(super) fn reader_handle(obj: Arc<SharedResourceObject>) -> Arc<dyn KObject> {
    grant(obj, READ)
}

impl KObject for SharedResourceHandle {
    fn on_handle_open(&self) {
        self.obj.handles.fetch_add(1, Ordering::Release);
    }

    fn on_handle_close(&self) {
        self.obj.handles.fetch_sub(1, Ordering::Release);
    }

    fn type_name(&self) -> &'static str {
        "DCompositionSharedResource"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Bridges a desktop `CAnimationTrigger` (`trigger283::SharedTriggerState`) into
/// the unified `SharedResourceObject` table keyed by `SharedTriggerState::id()`.
fn bridge_trigger_state(state: Arc<SharedTriggerState>) -> Result<Arc<SharedResourceObject>, NTSTATUS> {
    let tid = state.id();
    let mut bridges = TRIGGER_BRIDGES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = bridges.get(&tid).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    try_reserve_shared_slot()?;
    // Desktop `IDCompositionDesktopDevicePartner::CreateSharedResource` and
    // `uDWM!CAnimationClock` own the write marshaler; channel callers open for read.
    let obj = Arc::new(SharedResourceObject {
        id: NEXT_SHARED_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
        resource_type: MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER,
        handles: AtomicU32::new(0),
        grants: AtomicU32::new(0),
        writer_claimed: AtomicBool::new(true),
        read_state: AtomicU32::new(0),
        trigger: Some(state),
    });
    if bridges.len() >= 256 && bridges.len() % 64 == 0 {
        bridges.retain(|_, w| w.strong_count() > 0);
    }
    bridges.insert(tid, Arc::downgrade(&obj));
    Ok(obj)
}

/// Creates a channel-owned shared `ResourceObject` with writer lease already
/// claimed (`CApplicationChannel::CreateExternalSharedResource`, `0xa96fc`,
/// `batch132` `cmd 2` with `shared != 0`).
pub(super) fn create_shared_resource(resource_type: u32) -> Result<Arc<SharedResourceObject>, NTSTATUS> {
    match resource_type {
        MIL_RESOURCE_TYPE_CAPTURE_CONTROLLER
        | MIL_RESOURCE_TYPE_REGION_GEOMETRY
        | MIL_RESOURCE_TYPE_VISUAL_SURFACE
        | MIL_RESOURCE_TYPE_VISUAL => SharedResourceObject::alloc(resource_type, true, None),
        MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER => {
            SharedResourceObject::alloc(resource_type, true, Some(Arc::new(SharedTriggerState::new())))
        }
        0 => Err(STATUS_INVALID_PARAMETER),
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

/// Resolves a user handle to a `ResourceObject` (`CompositionObjectType = 1`,
/// `DirectComposition::ResourceObject::ResolveHandle`, `0xab91c`).
///
/// Accepts both `NtDCompositionCreateSharedResourceHandle` / `batch132` `cmd 9`
/// handles and desktop `CAnimationTrigger` handles from `trigger283` / `dwmapi #155`.
pub(super) fn resolve_shared_handle(handle: HANDLE) -> Result<Arc<SharedResourceObject>, NTSTATUS> {
    resolve_with_access(handle, READ).map(|(obj, _)| obj)
}

fn resolve_with_access(handle: HANDLE, required: u32) -> Result<(Arc<SharedResourceObject>, u32), NTSTATUS> {
    let owner = handles::get(handle).ok_or(STATUS_INVALID_HANDLE)?;
    if let Some(sh) = owner.as_any().downcast_ref::<SharedResourceHandle>() {
        if sh.access & required != required {
            return Err(STATUS_ACCESS_DENIED);
        }
        return Ok((Arc::clone(&sh.obj), sh.access));
    }
    if let Some(trig) = owner.as_any().downcast_ref::<trigger283::SharedTriggerHandle>() {
        return bridge_trigger_state(trig.state.clone()).map(|obj| (obj, ALL));
    }
    Err(STATUS_OBJECT_TYPE_MISMATCH)
}

/// Duplicates a `CompositionObjectType = 1` (`SharedResourceHandle` or desktop
/// `CAnimationTrigger` handle) or `CompositionObjectType = 3` (`DCompSyncObject`)
/// for `composition::NtDCompositionDuplicateHandleToProcess` (`0x239785..0x2397be`).
pub(super) fn can_duplicate(obj: &dyn KObject) -> bool {
    let ty = obj.as_any();
    ty.is::<SharedResourceHandle>() || ty.is::<trigger283::SharedTriggerHandle>()
        || ty.is::<dconn::DCompSyncObject>()
}

pub(in crate::misc) fn shared_trigger_object(handle: HANDLE) -> Option<Arc<SharedResourceObject>> {
    let sh = handles::get_as::<SharedResourceHandle>(handle)?;
    // The desktop trigger interface can export a writable handle.
    // A material reader cannot back that interface.
    if sh.access != ALL {
        return None;
    }
    sh.obj.trigger.as_ref()?;
    Some(sh.obj.clone())
}

// All acquisition, release and rollback are serialized by resource_transaction.
// Undo records retain the object, not the lease, so release followed by a
// second open in the same command buffer can hand off the writer.
pub(super) struct Binding {
    pub obj: Arc<SharedResourceObject>,
    pub writer: bool,
    source_access: u32,
    pub triggered: bool,
    previous_reader: u32,
    held: bool,
}

impl Binding {
    pub fn create(ty: u32) -> Result<Self, NTSTATUS> {
        Ok(Self {
            obj: create_shared_resource(ty)?, writer: true, source_access: ALL,
            triggered: false, previous_reader: 0, held: true,
        })
    }

    pub fn open(handle: HANDLE, ty: u32, writer: bool) -> Result<Self, NTSTATUS> {
        // OpenExternalSharedWriteResource requests access 2 (ab6f4),
        // OpenExternalSharedReadResource requests access 1 (ab7c8).
        let (obj, source_access) = resolve_with_access(handle, if writer { WRITE } else { READ })?;
        if obj.resource_type() != ty {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut binding = Self { obj, writer, source_access, triggered: false, previous_reader: 0, held: false };
        binding.claim()?;
        Ok(binding)
    }

    pub fn export_handle(&self) -> Result<HANDLE, NTSTATUS> {
        // A cmd 9 re-export must not upgrade a material reader to access 3.
        self.obj.export_with_access(self.source_access)
    }

    pub fn claim(&mut self) -> Result<(), NTSTATUS> {
        if self.writer {
            if !self.obj.try_claim_writer() {
                return Err(STATUS_ACCESS_DENIED);
            }
        } else {
            self.previous_reader = self.obj.try_claim_reader().ok_or(STATUS_ACCESS_DENIED)?;
        }
        self.held = true;
        Ok(())
    }

    pub fn release(&mut self, rollback: bool) {
        if !std::mem::take(&mut self.held) {
            return;
        }
        if self.writer {
            self.obj.release_writer();
        } else if rollback {
            self.obj.rollback_reader(self.previous_reader);
        } else {
            self.obj.release_reader();
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.release(false);
    }
}

/// Creates a standalone DirectComposition shared resource handle
/// (`win32kbase!NtDCompositionCreateSharedResourceHandle`, RVA `0xab2b0`).
///
/// Accepts only the three verified Windows 11 `10.0.26100.863` resource types:
/// - `0x13` (`CCaptureControllerMarshaler`)
/// - `0x80` (`CRegionGeometryMarshaler`)
/// - `0xb5` (`CVisualMarshaler`)
///
/// Rejects all other `resource_type` values (including `0x5c`
/// `CLegacyAnimationTriggerMarshaler`) with `STATUS_INVALID_PARAMETER` before
/// probing `out_handle`. Output copyout faults close any allocated handle and
/// return `STATUS_INVALID_PARAMETER` without mutating caller `LastError`.
pub unsafe extern "win64" fn NtDCompositionCreateSharedResourceHandle(
    resource_type: u32,
    out_handle: *mut HANDLE,
) -> NTSTATUS {
    if !matches!(
        resource_type,
        MIL_RESOURCE_TYPE_CAPTURE_CONTROLLER
            | MIL_RESOURCE_TYPE_REGION_GEOMETRY
            | MIL_RESOURCE_TYPE_VISUAL
    ) {
        return STATUS_INVALID_PARAMETER;
    }

    if !guest_writable(out_handle.cast(), std::mem::size_of::<HANDLE>()) {
        return STATUS_INVALID_PARAMETER;
    }

    let obj = match SharedResourceObject::alloc(resource_type, false, None) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let handle = match obj.export_handle() {
        Ok(h) => h,
        Err(status) => return status,
    };

    if memory::write_guest_io_bytes(out_handle.cast(), &(handle as usize).to_le_bytes()).is_err() {
        handles::close(handle);
        return STATUS_INVALID_PARAMETER;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, Guid};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::process::GetCurrentProcessId;
    use crate::kernel32::threads::CreateEventW;
    use crate::misc::dcomp::trigger283::{
        trigger_handle_info, E_ACCESSDENIED, IID_IDCompositionAnimationInternal,
        IID_IDCompositionAnimationTrigger, IID_IDCompositionDesktopDevicePartner,
    };
    use crate::misc::dcomp::{
        DCompositionCreateDevice2, DCompositionCreateSurfaceHandle, COMPOSITIONOBJECT_ALL_ACCESS,
    };
    use crate::misc::win32u::{batch132, composition, dconn, deleted278};
    use crate::ntdll::STATUS_ACCESS_VIOLATION;
    use crate::teb;
    use crate::types::{HRESULT, S_OK};
    use std::ffi::c_void;

    fn trigger_state_from_shared_handle(handle: HANDLE) -> Option<Arc<SharedTriggerState>> {
        let sh = handles::get_as::<SharedResourceHandle>(handle)?;
        sh.obj.trigger.as_ref().map(Arc::clone)
    }
    use std::ptr::{null, null_mut};

    const PAGE_STRIDE: usize = 0x4000;
    const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

    const CMD_CREATE_RESOURCE: u32 = 2;
    const CMD_OPEN_SHARED_RESOURCE: u32 = 3;
    const CMD_RELEASE_RESOURCE: u32 = 4;
    const CMD_OPEN_SHARED_RESOURCE_HANDLE: u32 = 9;
    const CMD_SET_RESOURCE_BUFFER_PROPERTY: u32 = 15;
    const CMD_SET_DELETED_TAG: u32 = 19;
    const CMD_ADD_VISUAL_CHILD: u32 = 20;
    const CMD_REMOVE_VISUAL_CHILD: u32 = 23;

    struct TestChannel {
        handle: HANDLE,
        id: u32,
        map: *mut u8,
    }

    impl TestChannel {
        unsafe fn new() -> Self {
            let mut ch: HANDLE = null_mut();
            let mut sz: usize = 0x4000;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            Self {
                handle: ch,
                id: ch as usize as u32,
                map: map.cast(),
            }
        }

        unsafe fn run(&self, words: &[u32]) -> (NTSTATUS, u32, u8) {
            for (i, &w) in words.iter().enumerate() {
                std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), self.map.add(i * 4), 4);
            }
            let mut processed = 0u32;
            let mut has_deleted = 0u8;
            let st = batch132::NtDCompositionProcessChannelBatchBuffer(
                self.id,
                (words.len() * 4) as u32,
                &mut processed,
                &mut has_deleted,
            );
            (st, processed, has_deleted)
        }

        unsafe fn read_handle_at_word(&self, word_idx: usize) -> HANDLE {
            let mut buf = [0u8; 8];
            std::ptr::copy_nonoverlapping(self.map.add(word_idx * 4), buf.as_mut_ptr(), 8);
            usize::from_le_bytes(buf) as HANDLE
        }
    }

    impl Drop for TestChannel {
        fn drop(&mut self) {
            unsafe {
                assert_eq!(
                    composition::NtDCompositionDestroyChannel(self.handle),
                    STATUS_SUCCESS
                );
            }
        }
    }

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = *(obj as *const *const usize);
        let addr = *vtbl.add(slot);
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn create_shared_resource_handle_validation_alignment_and_copyout() {
        unsafe {
            teb::set_last_error(0x2860_cafe);
            let sentinel = 0xdead_beef_cafe_babeusize as HANDLE;
            let mut out = sentinel;

            // Unsupported/invalid types fail before probing out_handle.
            for bad in [
                0u32,
                1,
                MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER,
                0xbb,
                0xbf,
                u32::MAX,
            ] {
                assert_eq!(
                    NtDCompositionCreateSharedResourceHandle(bad, &mut out),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(out, sentinel);
                assert_eq!(
                    NtDCompositionCreateSharedResourceHandle(bad, null_mut()),
                    STATUS_INVALID_PARAMETER
                );
            }

            // Output fault checks (NULL, NOACCESS, READONLY, guard straddle) do not leak handles.
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                0
            );
            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!ro.is_null());
            assert_ne!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );

            let live_before = handles::live_count();
            for bad_out in [
                null_mut::<HANDLE>(),
                pair.add(PAGE_STRIDE).cast::<HANDLE>(),
                pair.add(PAGE_STRIDE - 4).cast::<HANDLE>(),
                ro.cast::<HANDLE>(),
            ] {
                assert_eq!(
                    NtDCompositionCreateSharedResourceHandle(MIL_RESOURCE_TYPE_VISUAL, bad_out),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(handles::live_count(), live_before);

            // Positive creation for all three verified types at odd +1 alignment with guard bytes.
            let mut prev_id = 0u64;
            for rtype in [
                MIL_RESOURCE_TYPE_CAPTURE_CONTROLLER,
                MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                MIL_RESOURCE_TYPE_VISUAL,
            ] {
                let mut guard = [0x5au8; 10];
                let unaligned = guard.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(
                    NtDCompositionCreateSharedResourceHandle(rtype, unaligned),
                    STATUS_SUCCESS
                );
                assert_eq!((guard[0], guard[9]), (0x5a, 0x5a));
                let h = unaligned.read_unaligned();
                assert!(!h.is_null());
                let obj = resolve_shared_handle(h).unwrap();
                assert_eq!(obj.resource_type(), rtype);
                assert_ne!(obj.id(), prev_id);
                prev_id = obj.id();
                assert!(trigger_state_from_shared_handle(h).is_none());
                assert!(handles::close(h));
            }
            assert_eq!(teb::last_error(), 0x2860_cafe);
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(ro.cast(), 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn shared_resource_producer_consumer_leases_hierarchy_and_duplication() {
        unsafe {
            let pid = GetCurrentProcessId() as i32;
            let ch1 = TestChannel::new();
            let ch2 = TestChannel::new();
            let ch3 = TestChannel::new();

            // 1. Produce 0xb5 (CVisual) via NtDCompositionCreateSharedResourceHandle.
            let mut h_vis: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateSharedResourceHandle(MIL_RESOURCE_TYPE_VISUAL, &mut h_vis),
                STATUS_SUCCESS
            );
            let mut h_vis_dup: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(h_vis, pid, &mut h_vis_dup),
                STATUS_SUCCESS
            );
            assert_ne!(h_vis, h_vis_dup);
            assert_eq!(
                resolve_shared_handle(h_vis).unwrap().id(),
                resolve_shared_handle(h_vis_dup).unwrap().id()
            );

            // Open write (CHostVisualMarshaler) on ch1, reject wrong type and second writer.
            let h_lo = (h_vis as usize) as u32;
            let h_hi = ((h_vis as usize) >> 32) as u32;
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    h_lo,
                    h_hi,
                    MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                    1,
                ])
                .0,
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    h_lo,
                    h_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                ])
                .0,
                STATUS_SUCCESS
            );
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    h_lo,
                    h_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );

            // CHostVisualMarshaler participates in AddVisualChild / RemoveVisualChild.
            assert_eq!(
                ch1.run(&[
                    CMD_CREATE_RESOURCE,
                    2,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_ADD_VISUAL_CHILD,
                    1,
                    2,
                    1,
                    0,
                    CMD_REMOVE_VISUAL_CHILD,
                    1,
                    2,
                ])
                .0,
                STATUS_SUCCESS
            );

            // 0xb5 read-open is exclusive single-reader (0->2->3); second reader rejected.
            let dup_lo = (h_vis_dup as usize) as u32;
            let dup_hi = ((h_vis_dup as usize) >> 32) as u32;
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    2,
                    dup_lo,
                    dup_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            assert_eq!(
                ch3.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    2,
                    dup_lo,
                    dup_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );

            // Re-export via cmd 9 from ch1 (and verify non-shared visual slot 2 returns NOT_SUPPORTED).
            assert_eq!(
                ch1.run(&[CMD_OPEN_SHARED_RESOURCE_HANDLE, 2, 0, 0]).0,
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                ch1.run(&[CMD_OPEN_SHARED_RESOURCE_HANDLE, 1, 0, 0]).0,
                STATUS_SUCCESS
            );
            let h_re = ch1.read_handle_at_word(2);
            assert!(!h_re.is_null() && h_re != h_vis);
            assert_eq!(
                resolve_shared_handle(h_re).unwrap().id(),
                resolve_shared_handle(h_vis).unwrap().id()
            );

            // Tag + release on ch1 & ch2 releases both writer and reader leases for ch3.
            let tag = 0x2860_1122_3344_5566u64;
            let (st, _, has_del) = ch1.run(&[
                CMD_SET_DELETED_TAG,
                1,
                tag as u32,
                (tag >> 32) as u32,
                CMD_RELEASE_RESOURCE,
                1,
            ]);
            assert_eq!((st, has_del), (STATUS_SUCCESS, 1));
            let mut tags = [0u64; 2];
            let mut got = 0u32;
            assert_eq!(
                deleted278::NtDCompositionGetDeletedResources(ch1.id, 2, tags.as_mut_ptr(), &mut got),
                STATUS_SUCCESS
            );
            assert_eq!((got, tags[0]), (1, tag));
            assert_eq!(ch2.run(&[CMD_RELEASE_RESOURCE, 2]).0, STATUS_SUCCESS);

            // ch3 can now acquire both write and read leases on the same handle.
            let re_lo = (h_re as usize) as u32;
            let re_hi = ((h_re as usize) >> 32) as u32;
            assert_eq!(
                ch3.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    10,
                    re_lo,
                    re_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                    CMD_OPEN_SHARED_RESOURCE,
                    11,
                    re_lo,
                    re_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );

            // 2. Non-visual 0x80 (CRegionGeometry) allows concurrent multi-reader (0->1).
            let mut h_reg: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateSharedResourceHandle(
                    MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                    &mut h_reg
                ),
                STATUS_SUCCESS
            );
            let r_lo = (h_reg as usize) as u32;
            let r_hi = ((h_reg as usize) >> 32) as u32;
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    20,
                    r_lo,
                    r_hi,
                    MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    20,
                    r_lo,
                    r_hi,
                    MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            // Read-only marshaler SetBufferProperty returns STATUS_INVALID_PARAMETER (0x1c1d40).
            assert_eq!(
                ch1.run(&[CMD_SET_RESOURCE_BUFFER_PROPERTY, 20, 0, 0]).0,
                STATUS_INVALID_PARAMETER
            );

            // Wrong KObject types (Event, CompositionSurfaceHandle) -> STATUS_OBJECT_TYPE_MISMATCH.
            let ev = CreateEventW(null_mut(), 0, 0, null());
            let mut surf: HANDLE = null_mut();
            assert_eq!(
                DCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_ALL_ACCESS, null(), &mut surf),
                S_OK
            );
            for foreign in [ev, surf] {
                let f_lo = (foreign as usize) as u32;
                let f_hi = ((foreign as usize) >> 32) as u32;
                assert_eq!(
                    ch1.run(&[
                        CMD_OPEN_SHARED_RESOURCE,
                        99,
                        f_lo,
                        f_hi,
                        MIL_RESOURCE_TYPE_VISUAL,
                        0,
                    ])
                    .0,
                    STATUS_OBJECT_TYPE_MISMATCH
                );
            }

            // DCompSyncObject (CompositionObjectType = 3) duplicates via NtDCompositionDuplicateHandleToProcess.
            let mut sync_h: HANDLE = null_mut();
            let mut sync_dup: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateSynchronizationObject(&mut sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(sync_h, pid, &mut sync_dup),
                STATUS_SUCCESS
            );
            assert_ne!(sync_h, sync_dup);

            // Rollback on copyout AV must close handles exported by cmd 9.
            let live_before = handles::live_count();
            let words = [CMD_OPEN_SHARED_RESOURCE_HANDLE, 20, 0, 0];
            for (i, &w) in words.iter().enumerate() {
                std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), ch1.map.add(i * 4), 4);
            }
            let mut dummy_del = 0u8;
            assert_eq!(
                batch132::NtDCompositionProcessChannelBatchBuffer(
                    ch1.id,
                    (words.len() * 4) as u32,
                    null_mut(),
                    &mut dummy_del,
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(handles::live_count(), live_before);

            assert!(handles::close(sync_dup));
            assert!(handles::close(sync_h));
            assert!(handles::close(surf));
            assert!(handles::close(ev));
            assert!(handles::close(h_reg));
            assert!(handles::close(h_re));
            assert!(handles::close(h_vis_dup));
            assert!(handles::close(h_vis));
        }
    }

    #[test]
    fn desktop_shared_animation_trigger_roundtrips_with_win32u_channels() {
        unsafe {
            let pid = GetCurrentProcessId() as i32;
            let ch1 = TestChannel::new();
            let ch2 = TestChannel::new();

            let mut dev_a: *mut c_void = null_mut();
            let mut dev_b: *mut c_void = null_mut();
            assert_eq!(
                DCompositionCreateDevice2(
                    null_mut(),
                    &IID_IDCompositionDesktopDevicePartner,
                    &mut dev_a,
                ),
                S_OK
            );
            assert_eq!(
                DCompositionCreateDevice2(
                    null_mut(),
                    &IID_IDCompositionDesktopDevicePartner,
                    &mut dev_b,
                ),
                S_OK
            );

            type CreateSharedFn =
                unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
            type OpenHandleFn =
                unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut HANDLE) -> HRESULT;
            type OpenSharedFn = unsafe extern "win64" fn(
                *mut c_void,
                HANDLE,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT;
            type CreateAnimFn = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
            type SetTriggerTimeFn = unsafe extern "win64" fn(*mut c_void, *const i64) -> HRESULT;
            type SetAnimTriggerFn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;

            let create_shared_a: CreateSharedFn = vtbl_fn(dev_a, 27);
            let open_handle_a: OpenHandleFn = vtbl_fn(dev_a, 28);
            let open_shared_b: OpenSharedFn = vtbl_fn(dev_b, 29);
            let create_anim_b: CreateAnimFn = vtbl_fn(dev_b, 23);

            // Non-trigger handle from NtDCompositionCreateSharedResourceHandle must fail OpenSharedResource(Trigger).
            let mut h_vis: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateSharedResourceHandle(MIL_RESOURCE_TYPE_VISUAL, &mut h_vis),
                STATUS_SUCCESS
            );
            let mut bad_trig: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                open_shared_b(dev_b, h_vis, &IID_IDCompositionAnimationTrigger, &mut bad_trig),
                E_HANDLE
            );
            assert!(bad_trig.is_null());
            assert!(handles::close(h_vis));

            // Direction 1: Desktop CAnimationTrigger -> DuplicateHandleToProcess -> cmd 3 (read) -> cmd 9 -> OpenSharedResource.
            let mut trig_a: *mut c_void = null_mut();
            assert_eq!(
                create_shared_a(dev_a, &IID_IDCompositionAnimationTrigger, &mut trig_a),
                S_OK
            );
            let mut h_a: HANDLE = null_mut();
            assert_eq!(open_handle_a(dev_a, trig_a, &mut h_a), S_OK);
            let mut h_a_dup: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(h_a, pid, &mut h_a_dup),
                STATUS_SUCCESS
            );
            let a_lo = (h_a_dup as usize) as u32;
            let a_hi = ((h_a_dup as usize) >> 32) as u32;
            // Writer is owned by dev_a, so write open is ACCESS_DENIED while read open succeeds.
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    a_lo,
                    a_hi,
                    MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER,
                    1,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    a_lo,
                    a_hi,
                    MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER,
                    0,
                    CMD_OPEN_SHARED_RESOURCE_HANDLE,
                    1,
                    0,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            let h_re_a = ch1.read_handle_at_word(8);
            assert!(!h_re_a.is_null());
            let mut trig_b: *mut c_void = null_mut();
            assert_eq!(
                open_shared_b(dev_b, h_re_a, &IID_IDCompositionAnimationTrigger, &mut trig_b),
                S_OK
            );
            let set_time_a: SetTriggerTimeFn = vtbl_fn(trig_a, 3);
            let t1 = 987_654_321i64;
            assert_eq!(set_time_a(trig_a, &t1), S_OK);
            assert_eq!(trigger_handle_info(h_a).map(|(_, t)| t), Some(Some(t1)));
            assert_eq!(
                trigger_state_from_shared_handle(h_re_a).and_then(|s| s.time()),
                Some(t1)
            );

            // Direction 2: Win32u cmd 2 (shared 0x5c) -> cmd 15 (SetBufferProperty) -> cmd 9 -> Desktop OpenSharedResource + SetAnimationTrigger.
            let t2 = 0x1122_3344_5566_7788i64;
            assert_eq!(
                ch1.run(&[
                    CMD_CREATE_RESOURCE,
                    2,
                    MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER,
                    1,
                    CMD_SET_RESOURCE_BUFFER_PROPERTY,
                    2,
                    0,
                    8,
                    t2 as u32,
                    (t2 >> 32) as u32,
                    CMD_OPEN_SHARED_RESOURCE_HANDLE,
                    2,
                    0,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            // Second SetBufferProperty on same marshaler fails with STATUS_ACCESS_DENIED (0x247ab1).
            assert_eq!(
                ch1.run(&[CMD_SET_RESOURCE_BUFFER_PROPERTY, 2, 0, 0]).0,
                STATUS_ACCESS_DENIED
            );
            let h_w = ch1.read_handle_at_word(12);
            assert!(!h_w.is_null());
            assert_eq!(
                trigger_state_from_shared_handle(h_w).and_then(|s| s.time()),
                Some(t2)
            );

            let mut trig_from_w: *mut c_void = null_mut();
            assert_eq!(
                open_shared_b(dev_b, h_w, &IID_IDCompositionAnimationTrigger, &mut trig_from_w),
                S_OK
            );
            let mut anim_b: *mut c_void = null_mut();
            let mut anim_b_int: *mut c_void = null_mut();
            assert_eq!(create_anim_b(dev_b, &mut anim_b), S_OK);
            assert_eq!(
                com_call_qi(anim_b, &IID_IDCompositionAnimationInternal, &mut anim_b_int),
                S_OK
            );
            let set_anim_trig: SetAnimTriggerFn = vtbl_fn(anim_b_int, 9);
            assert_eq!(set_anim_trig(anim_b_int, trig_from_w), S_OK);
            assert_eq!(set_anim_trig(anim_b_int, trig_b), E_ACCESSDENIED);

            // Release creator on ch1 so ch2 can claim exclusive writer lease and clear via cmd 15 (0 bytes).
            assert_eq!(ch1.run(&[CMD_RELEASE_RESOURCE, 2]).0, STATUS_SUCCESS);
            let w_lo = (h_w as usize) as u32;
            let w_hi = ((h_w as usize) >> 32) as u32;
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    3,
                    w_lo,
                    w_hi,
                    MIL_RESOURCE_TYPE_LEGACY_ANIMATION_TRIGGER,
                    1,
                    CMD_SET_RESOURCE_BUFFER_PROPERTY,
                    3,
                    0,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            assert_eq!(
                trigger_state_from_shared_handle(h_w).and_then(|s| s.time()),
                None
            );

            assert!(handles::close(h_w));
            assert!(handles::close(h_re_a));
            assert!(handles::close(h_a_dup));
            assert!(handles::close(h_a));
            com_call_release(anim_b_int);
            com_call_release(anim_b);
            com_call_release(trig_from_w);
            com_call_release(trig_b);
            com_call_release(trig_a);
            com_call_release(dev_b);
            com_call_release(dev_a);
        }
    }
}
