//! Verified DirectComposition shared animation-trigger resources and
//! `IDCompositionDesktopDevicePartner` / `IDCompositionAnimationInternal` COM
//! plumbing supporting `dwmapi.dll` `#155` (`DwmpGetAnimationClockToken`).
//!
//! # Primary factual ABI & semantics evidence (static read-only retail PE analysis)
//! - Retail x64 `dcomp.dll` `10.0.17763.592`:
//!   - `IDCompositionDesktopDevicePartner` (`IID = d14b6158-c3fa-4bce-9c1f-b61d8665eab0`,
//!     RVA `0x169a60` / `0x194780`, device QI `0x1a932..0x1a9aa`, `DCompositionCreateDevice2`
//!     `0x61b84`, `DCompositionCreateDevice3` `0x1afd4`) shares the `[rcx + 0x10]`
//!     `IDCompositionDesktopDevice` face (vtable `0x1461e8`) and appends:
//!     - slot 27 (`+0xd8`, RVA `0x1a320`): `CreateSharedResource(REFIID riid, void **ppv)`
//!       (null `ppv` -> `E_INVALIDARG`; zeroes `*ppv`; unsupported IID -> `E_INVALIDARG`
//!       via `0x1aa00..0x7bbac`).
//!     - slot 28 (`+0xe0`, RVA `0x1a1b0`): `OpenSharedResourceHandle(IUnknown *res, HANDLE *out)`
//!       (null `out` or null/foreign/wrong-device `res` -> `E_INVALIDARG` and zeroes `*out`;
//!       exports a kernel composition resource handle via batch cmd 6 `0x1a274`).
//!     - slot 29 (`+0xe8`, RVA `0x61920` -> `0x442e0`): `OpenSharedResource(HANDLE h, REFIID riid, void **ppv)`
//!       (null `ppv` -> `E_INVALIDARG`; zeroes `*ppv`; null/invalid/wrong-type `h` -> `E_HANDLE`
//!       `0x80070006` via `0x8adfa` / `0x26464`; unsupported IID -> `E_INVALIDARG`).
//!   - `CAnimationTrigger` (`IID = 64217f82-b1ca-430c-8a88-6cedec74c860`, RVA `0x169b40`,
//!     resource type `4` at `0x1ab82..0x1ac9b`, ctor `0x65910`, vtable `0x14e200`, 4 slots):
//!     - slot 0 (`+0x00`, `0xcc00`): `QueryInterface` (`64217f82-...` and `IUnknown`; null `ppv`
//!       -> `E_INVALIDARG`, others -> `E_NOINTERFACE`).
//!     - slot 1 (`+0x08`, `0x658c0`): `AddRef`.
//!     - slot 2 (`+0x10`, `0xcb60`): `Release`.
//!     - slot 3 (`+0x18`, `0x97800` -> `0x23eb0`): `SetTriggerTime(const LARGE_INTEGER *pTime)`
//!       (nullable: `NULL` clears the trigger property with 0 bytes; non-null sets the 8-byte
//!       QPC timestamp).
//!   - `IDCompositionAnimationInternal` (`IID = cadfc221-2187-4f55-b289-01544817b158`,
//!     RVA `0x169f10`, animation QI `0x4105c`, vtable `0x1483c0`):
//!     - slot 9 (`+0x48`, `0x976b0`): `SetAnimationTrigger(IUnknown *pTrigger)` (rejects with
//!       `E_ACCESSDENIED` `0x80070005` if `SetAbsoluteBeginTime` or a trigger is already set;
//!       rejects null/non-trigger/cross-device trigger with `E_INVALIDARG`; retains trigger).
//!     - `SetAbsoluteBeginTime` (`0x975b0`, slot 4) rejects with `E_ACCESSDENIED` when a
//!       trigger is already bound; `Reset` (`0x41510` -> `0x415d7`, slot 3) releases the
//!       bound trigger and clears the begin-time flag so either may be configured again.
//! - Retail x64 `dwmapi.dll` `10.0.26100.863`:
//!   - `#155` (`DwmpGetAnimationClockToken`, RVA `0x11910`): `(const GUID *, HANDLE *) -> HRESULT`,
//!     zeroes `*out_token` on entry, ALPC `0x40000068`.
//!   - `CInputPaneAnimationCoordinator::AddAnimation` (`0x15080..0x151a1`): QIs device for
//!     `d14b6158-...`, QIs animation for `cadfc221-...`, calls `#155` (`0x1511a`), opens the
//!     returned handle via `+0xe8` (`OpenSharedResource`) with `64217f82-...` (`0x15145`),
//!     binds it to the animation via `+0x48` (`SetAnimationTrigger`, `0x1516b`), and closes
//!     the handle via `CloseHandle` (`0x1517a`).
//! - Retail x64 `uDWM.dll` `10.0.19041.388` (`CAnimationClock::GetToken`):
//!   - Lazily creates a shared `CAnimationTrigger` (`+0x68`) via `+0xd8` (`CreateSharedResource`),
//!     exports a fresh handle via `+0xe0` (`OpenSharedResourceHandle`), and releases `+0x68`
//!     on `Reset`/destructor.
//! - Retail x64 `win32kbase.sys` `10.0.26100.863` (`win32kbase_26100.pdb`):
//!   - `CSharedResourceMarshaler<CLegacyAnimationTriggerMarshaler>`,
//!     `CLegacyAnimationTriggerMarshaler::SetBufferProperty`, and
//!     `CApplicationChannel::OpenSharedResourceHandle`.

use super::shared::Graph;
use super::{PAnim, ANIMATIONS, E_HANDLE};
use crate::com::{guid, private::PrivateComTable, register_vtable_once, Guid, IID_IUnknown};
use crate::handles::{self, KObject};
use crate::kernel32::memory::{
    guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes,
};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, HANDLE, HRESULT, INVALID_HANDLE_VALUE, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

pub(in crate::misc) const IID_IDCompositionDesktopDevicePartner: Guid =
    guid("d14b6158-c3fa-4bce-9c1f-b61d8665eab0");
pub(in crate::misc) const IID_IDCompositionAnimationTrigger: Guid =
    guid("64217f82-b1ca-430c-8a88-6cedec74c860");
pub(in crate::misc) const IID_IDCompositionAnimationInternal: Guid =
    guid("cadfc221-2187-4f55-b289-01544817b158");

pub(in crate::misc) const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

static NEXT_SHARED_TRIGGER_ID: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Checked Unaligned Guest I/O
// ---------------------------------------------------------------------------

#[inline]
unsafe fn guest_readable(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize
        && guest_io_accessible(addr, len, false)
        && !crate::heap::size(addr as *mut c_void).is_some_and(|limit| limit < len)
}

#[inline]
unsafe fn guest_writable(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize
        && guest_io_accessible(addr, len, true)
        && !crate::heap::size(addr as *mut c_void).is_some_and(|limit| limit < len)
}

unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !guest_readable(ptr as usize, size_of::<Guid>()) {
        return Err(E_INVALIDARG);
    }
    let mut buf = [0u8; 16];
    read_guest_io_bytes(ptr.cast(), &mut buf).map_err(|_| E_INVALIDARG)?;
    Ok(Guid::from_bytes(buf))
}

unsafe fn read_guest_i64(ptr: *const i64) -> Result<i64, HRESULT> {
    if !guest_readable(ptr as usize, size_of::<i64>()) {
        return Err(E_INVALIDARG);
    }
    let mut buf = [0u8; 8];
    read_guest_io_bytes(ptr.cast(), &mut buf).map_err(|_| E_INVALIDARG)?;
    Ok(i64::from_le_bytes(buf))
}

pub(super) unsafe fn valid_output(addr: usize) -> bool {
    let n = size_of::<usize>();
    guest_writable(addr, n) && !TRIGGERS.overlaps_any(addr, n) && !ANIMATIONS.overlaps_any(addr, n)
}

unsafe fn write_guest_usize(ptr: *mut u8, val: usize) -> Result<(), HRESULT> {
    if !valid_output(ptr as usize) {
        return Err(E_INVALIDARG);
    }
    write_guest_io_bytes(ptr, &val.to_le_bytes()).map_err(|_| E_INVALIDARG)
}

// ---------------------------------------------------------------------------
// Shared Trigger Kernel Object & Producer Handle
// ---------------------------------------------------------------------------

pub(in crate::misc) struct SharedTriggerState {
    id: u64,
    trigger_time: Mutex<Option<i64>>,
}

impl SharedTriggerState {
    pub(in crate::misc) fn new() -> Self {
        Self {
            id: NEXT_SHARED_TRIGGER_ID.fetch_add(1, Ordering::Relaxed),
            trigger_time: Mutex::new(None),
        }
    }

    pub(in crate::misc) fn set_time(&self, time: Option<i64>) {
        *self.trigger_time.lock().unwrap_or_else(|e| e.into_inner()) = time;
    }

    pub(in crate::misc) fn id(&self) -> u64 {
        self.id
    }

    pub(in crate::misc) fn time(&self) -> Option<i64> {
        *self.trigger_time.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(in crate::misc) struct SharedTriggerHandle {
    pub(in crate::misc) state: Arc<SharedTriggerState>,
}

impl KObject for SharedTriggerHandle {
    fn type_name(&self) -> &'static str {
        "DCompositionAnimationTrigger"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// DWM animation-clock handle to its lazily allocated shared DComp
/// `CAnimationTrigger` resource (`uDWM!CAnimationClock` `+0x68`).
#[derive(Clone)]
pub(in crate::misc) struct ClockTrigger {
    state: Arc<SharedTriggerState>,
}

impl ClockTrigger {
    pub(in crate::misc) fn new() -> Self {
        Self { state: Arc::new(SharedTriggerState::new()) }
    }

    pub(in crate::misc) fn export_handle(&self) -> Result<HANDLE, HRESULT> {
        let obj = Arc::new(SharedTriggerHandle { state: Arc::clone(&self.state) });
        let h = handles::insert(obj);
        if h.is_null() { Err(crate::types::E_OUTOFMEMORY) } else { Ok(h) }
    }

    pub(in crate::misc) fn set_time(&self, time: Option<i64>) {
        self.state.set_time(time);
    }
}

#[cfg(test)]
pub(in crate::misc) fn trigger_handle_info(handle: HANDLE) -> Option<(u64, Option<i64>)> {
    let sh = handles::get_as::<SharedTriggerHandle>(handle)?;
    Some((sh.state.id(), sh.state.time()))
}

// ---------------------------------------------------------------------------
// CAnimationTrigger COM Object (4-slot vtable, IID 64217f82-...)
// ---------------------------------------------------------------------------

struct TriggerInner {
    owner_dev: Weak<Graph>,
    state: Arc<SharedTriggerState>,
    channel_object: Option<Arc<crate::misc::win32u::share286::SharedResourceObject>>,
}

type PTrigger = *mut c_void;
static TRIGGERS: LazyLock<PrivateComTable<TriggerInner>> =
    LazyLock::new(|| PrivateComTable::new(65536));

unsafe extern "win64" fn trigger_add_ref(this: PTrigger) -> u32 {
    TRIGGERS.add_ref(this)
}

unsafe extern "win64" fn trigger_release(this: PTrigger) -> u32 {
    TRIGGERS.release(this).0
}

unsafe extern "win64" fn trigger_qi(
    this: PTrigger,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if write_guest_usize(ppv.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    if TRIGGERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IDCompositionAnimationTrigger || iid == IID_IUnknown {
        if trigger_add_ref(this) == 0 { return E_INVALIDARG; }
        if write_guest_usize(ppv.cast(), this as usize).is_err() {
            trigger_release(this);
            return E_INVALIDARG;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn trigger_set_time(this: PTrigger, time_ptr: *const i64) -> HRESULT {
    let Some(trig) = TRIGGERS.pin(this) else { return E_INVALIDARG };
    if trig.channel_object.is_some() {
        return E_ACCESSDENIED;
    }
    let next = if time_ptr.is_null() {
        None
    } else {
        let Ok(t) = read_guest_i64(time_ptr) else {
            return E_INVALIDARG;
        };
        Some(t)
    };
    trig.state.set_time(next);
    S_OK
}

fn trigger_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            trigger_qi as *const () as usize,
            trigger_add_ref as *const () as usize,
            trigger_release as *const () as usize,
            trigger_set_time as *const () as usize,
        ]
    })
}

unsafe fn publish_trigger(
    dev: &Arc<Graph>, state: Arc<SharedTriggerState>,
    channel_object: Option<Arc<crate::misc::win32u::share286::SharedResourceObject>>,
    out: *mut PTrigger,
) -> HRESULT {
    let inner = Arc::new(TriggerInner { owner_dev: Arc::downgrade(dev), state, channel_object });
    let trig = match TRIGGERS.alloc(trigger_vtbl(), inner) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_guest_usize(out.cast(), trig as usize).is_err() {
        TRIGGERS.revoke(trig);
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IDCompositionDesktopDevicePartner Slots 27..29 (+0xd8, +0xe0, +0xe8)
// ---------------------------------------------------------------------------

/// `IDCompositionDesktopDevicePartner::CreateSharedResource` (`+0xd8`).
pub(super) unsafe extern "win64" fn dev2_create_shared_resource(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if write_guest_usize(out.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    let Some(dev) = Graph::lookup(this) else { return E_INVALIDARG };
    let Ok(iid) = read_guest_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid != IID_IDCompositionAnimationTrigger {
        return E_INVALIDARG;
    }
    publish_trigger(&dev, Arc::new(SharedTriggerState::new()), None, out)
}

/// `IDCompositionDesktopDevicePartner::OpenSharedResourceHandle` (`+0xe0`).
pub(super) unsafe extern "win64" fn dev2_open_shared_resource_handle(
    this: *mut c_void,
    resource: *mut c_void,
    out_handle: *mut HANDLE,
) -> HRESULT {
    if write_guest_usize(out_handle.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    let Some(dev) = Graph::lookup(this) else { return E_INVALIDARG };
    let Some(trig) = TRIGGERS.pin(resource) else {
        return E_INVALIDARG;
    };
    let Some(owner) = trig.owner_dev.upgrade() else {
        return E_INVALIDARG;
    };
    if !Arc::ptr_eq(&owner, &dev) {
        return E_INVALIDARG;
    }
    let result = match &trig.channel_object {
        Some(obj) => obj.export_handle().map_err(|_| crate::types::E_OUTOFMEMORY),
        None => ClockTrigger { state: trig.state.clone() }.export_handle(),
    };
    let handle = match result {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    if write_guest_usize(out_handle.cast(), handle as usize).is_err() {
        handles::close(handle);
        return E_INVALIDARG;
    }
    S_OK
}

/// `IDCompositionDesktopDevicePartner::OpenSharedResource` (`+0xe8`).
pub(super) unsafe extern "win64" fn dev2_open_shared_resource(
    this: *mut c_void,
    handle: HANDLE,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if write_guest_usize(out.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return E_HANDLE;
    }
    let Some(dev) = Graph::lookup(this) else { return E_INVALIDARG };
    let Ok(iid) = read_guest_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid != IID_IDCompositionAnimationTrigger {
        return E_INVALIDARG;
    }
    if let Some(sh) = handles::get_as::<SharedTriggerHandle>(handle) {
        return publish_trigger(&dev, sh.state.clone(), None, out);
    }
    let Some(obj) = crate::misc::win32u::share286::shared_trigger_object(handle) else { return E_HANDLE };
    let Some(state) = obj.trigger_state().cloned() else { return E_HANDLE };
    publish_trigger(&dev, state, Some(obj), out)
}

// ---------------------------------------------------------------------------
// IDCompositionAnimationInternal Slot 9 (+0x48): SetAnimationTrigger
// ---------------------------------------------------------------------------

// One lock protects mutually exclusive start modes. Only the native table
// can release this reference, even if a guest replaces the visible vtable.
pub(super) enum Start {
    // Reset replaces the cell. An in-flight commit can only publish a
    // timestamp to the animation generation that it actually sampled.
    Implicit(Arc<OnceLock<i64>>),
    Absolute(i64),
    Trigger(usize),
}

impl Start {
    pub(super) fn qpc(&self) -> Option<i64> {
        match self {
            Self::Implicit(t) => t.get().copied(),
            Self::Absolute(t) => Some(*t),
            Self::Trigger(addr) => unsafe { TRIGGERS.pin(*addr as PTrigger) }?.state.time(),
        }
    }
}

impl Drop for Start {
    fn drop(&mut self) {
        if let Self::Trigger(addr) = self {
            unsafe { trigger_release(*addr as PTrigger); }
        }
    }
}

/// `IDCompositionAnimationInternal::SetAnimationTrigger` (`+0x48`).
pub(super) unsafe extern "win64" fn anim_set_animation_trigger(
    this: PAnim,
    trigger: *mut c_void,
) -> HRESULT {
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    let mut start = inner.start.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(&*start, Start::Implicit(t) if t.get().is_none()) || inner.ended() {
        return E_ACCESSDENIED;
    }
    if TRIGGERS.add_ref(trigger) == 0 {
        return E_INVALIDARG;
    }
    let retained = Start::Trigger(trigger as usize);
    let Some(trig) = TRIGGERS.pin(trigger) else { return E_INVALIDARG };
    let (Some(anim_dev), Some(trig_dev)) = (
        inner.owner.upgrade(),
        trig.owner_dev.upgrade(),
    ) else {
        return E_INVALIDARG;
    };
    if !Arc::ptr_eq(&anim_dev, &trig_dev) {
        return E_INVALIDARG;
    }
    *start = retained;
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        dev_create_surface_from_handle_impl, DCompDeviceObj, DCompositionCreateDevice2,
        DCompositionCreateSurfaceHandle, COMPOSITIONOBJECT_ALL_ACCESS,
        IID_IDCompositionDesktopDevice, IID_IDCompositionVisual,
    };
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::kernel32::threads::DuplicateHandle;
    use crate::types::FALSE;
    use std::ptr::null_mut;

    const CURRENT_PROCESS: HANDLE = (-1isize) as HANDLE;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0002;

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = *(obj as *const *const usize);
        let addr = *vtbl.add(slot);
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn partner_shared_trigger_cross_device_lifecycle_and_animation_binding() {
        unsafe {
            let mut dev_a: *mut c_void = null_mut();
            let mut dev_b: *mut c_void = null_mut();
            assert_eq!(
                DCompositionCreateDevice2(null_mut(), &IID_IDCompositionDesktopDevicePartner, &mut dev_a),
                S_OK
            );
            assert_eq!(
                DCompositionCreateDevice2(null_mut(), &IID_IDCompositionDesktopDevice, &mut dev_b),
                S_OK
            );
            let mut dev_b_partner: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(dev_b, &IID_IDCompositionDesktopDevicePartner, &mut dev_b_partner),
                S_OK
            );
            assert_eq!(dev_b, dev_b_partner);

            type CreateSharedFn = unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
            type OpenHandleFn = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut HANDLE) -> HRESULT;
            type OpenSharedFn = unsafe extern "win64" fn(*mut c_void, HANDLE, *const Guid, *mut *mut c_void) -> HRESULT;
            type CreateAnimFn = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
            type SetTriggerTimeFn = unsafe extern "win64" fn(*mut c_void, *const i64) -> HRESULT;
            type SetAnimTriggerFn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
            type SetBeginTimeFn = unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT;
            type ResetAnimFn = unsafe extern "win64" fn(*mut c_void) -> HRESULT;

            let create_shared: CreateSharedFn = vtbl_fn(dev_a, 27);
            let open_handle: OpenHandleFn = vtbl_fn(dev_a, 28);
            let open_shared_b: OpenSharedFn = vtbl_fn(dev_b_partner, 29);
            let open_handle_b: OpenHandleFn = vtbl_fn(dev_b_partner, 28);
            let create_anim_a: CreateAnimFn = vtbl_fn(dev_a, 23);
            let create_anim_b: CreateAnimFn = vtbl_fn(dev_b_partner, 23);

            // Negative checks on partner methods.
            let mut out_ptr: *mut c_void = 0xdead_beefusize as *mut c_void;
            assert_eq!(create_shared(dev_a, &IID_IDCompositionAnimationTrigger, null_mut()), E_INVALIDARG);
            assert_eq!(create_shared(dev_a, &IID_IDCompositionVisual, &mut out_ptr), E_INVALIDARG);
            assert!(out_ptr.is_null());
            assert_eq!(dev2_create_shared_resource(null_mut(), &IID_IDCompositionAnimationTrigger, &mut out_ptr), E_INVALIDARG);

            let mut out_h: HANDLE = 0xdead_beefusize as HANDLE;
            assert_eq!(open_handle(dev_a, null_mut(), &mut out_h), E_INVALIDARG);
            assert!(out_h.is_null());
            assert_eq!(open_shared_b(dev_b_partner, null_mut(), &IID_IDCompositionAnimationTrigger, &mut out_ptr), E_HANDLE);
            assert_eq!(
                open_shared_b(dev_b_partner, INVALID_HANDLE_VALUE, &IID_IDCompositionAnimationTrigger, &mut out_ptr),
                E_HANDLE
            );

            // Surface handles are distinct kernel objects and must NOT alias shared triggers.
            let mut surf_h: HANDLE = null_mut();
            assert_eq!(DCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_ALL_ACCESS, std::ptr::null(), &mut surf_h), S_OK);
            assert_eq!(
                open_shared_b(dev_b_partner, surf_h, &IID_IDCompositionAnimationTrigger, &mut out_ptr),
                E_HANDLE
            );
            assert!(handles::close(surf_h));

            // Create shared CAnimationTrigger on dev_a, export handle, duplicate handle, open on dev_b.
            let mut trig_a: *mut c_void = null_mut();
            assert_eq!(create_shared(dev_a, &IID_IDCompositionAnimationTrigger, &mut trig_a), S_OK);
            assert!(!trig_a.is_null());

            // QI on CAnimationTrigger supports IUnknown and IID_IDCompositionAnimationTrigger only.
            let mut qi_same: *mut c_void = null_mut();
            let mut qi_unk: *mut c_void = null_mut();
            let mut qi_bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(trig_a, &IID_IDCompositionAnimationTrigger, &mut qi_same), S_OK);
            assert_eq!(com_call_qi(trig_a, &IID_IUnknown, &mut qi_unk), S_OK);
            assert_eq!(qi_same, trig_a);
            assert_eq!(qi_unk, trig_a);
            assert_eq!(com_call_qi(trig_a, &IID_IDCompositionVisual, &mut qi_bad), E_NOINTERFACE);
            assert!(qi_bad.is_null());
            com_call_release(qi_same);
            com_call_release(qi_unk);

            // Export handle on dev_a works; exporting trig_a on dev_b fails (device ownership).
            let mut h1: HANDLE = null_mut();
            assert_eq!(open_handle_b(dev_b_partner, trig_a, &mut h1), E_INVALIDARG);
            assert!(h1.is_null());
            assert_eq!(open_handle(dev_a, trig_a, &mut h1), S_OK);
            assert!(!h1.is_null());

            // Shared trigger handle must NOT alias CompositionSurfaceHandle.
            let mut bad_surf: *mut c_void = null_mut();
            assert_eq!(dev_create_surface_from_handle_impl(DCompDeviceObj::from_dev2(dev_b_partner), h1, &mut bad_surf), E_HANDLE);

            // DuplicateHandle + OpenSharedResource onto dev_b shares the exact underlying trigger.
            let mut h2: HANDLE = null_mut();
            assert_ne!(DuplicateHandle(CURRENT_PROCESS, h1, CURRENT_PROCESS, &mut h2, 0, FALSE, DUPLICATE_SAME_ACCESS), FALSE);
            let mut trig_b: *mut c_void = null_mut();
            assert_eq!(open_shared_b(dev_b_partner, h2, &IID_IDCompositionAnimationTrigger, &mut trig_b), S_OK);
            assert!(!trig_b.is_null());

            // SetTriggerTime on trig_a propagates to the shared state visible through h1/h2/trig_b.
            let set_time_a: SetTriggerTimeFn = vtbl_fn(trig_a, 3);
            let set_time_b: SetTriggerTimeFn = vtbl_fn(trig_b, 3);
            let t1 = 123_456_789i64;
            assert_eq!(set_time_a(trig_a, &t1), S_OK);
            assert_eq!(trigger_handle_info(h1).map(|(_, t)| t), Some(Some(t1)));
            assert_eq!(trigger_handle_info(h2).map(|(_, t)| t), Some(Some(t1)));
            assert_eq!(set_time_b(trig_b, std::ptr::null()), S_OK);
            assert_eq!(trigger_handle_info(h1).map(|(_, t)| t), Some(None));

            // Animation binding on dev_b via IDCompositionAnimationInternal (+0x48).
            let mut anim_a: *mut c_void = null_mut();
            let mut anim_b: *mut c_void = null_mut();
            assert_eq!(create_anim_a(dev_a, &mut anim_a), S_OK);
            assert_eq!(create_anim_b(dev_b_partner, &mut anim_b), S_OK);

            let mut anim_b_int: *mut c_void = null_mut();
            assert_eq!(com_call_qi(anim_b, &IID_IDCompositionAnimationInternal, &mut anim_b_int), S_OK);
            assert_eq!(anim_b_int, anim_b);

            let set_anim_trig: SetAnimTriggerFn = vtbl_fn(anim_b_int, 9);
            let set_begin_b: SetBeginTimeFn = vtbl_fn(anim_b, 4);
            let reset_b: ResetAnimFn = vtbl_fn(anim_b, 3);

            // Cross-device trigger (trig_a on anim_b) rejected with E_INVALIDARG.
            assert_eq!(set_anim_trig(anim_b_int, trig_a), E_INVALIDARG);
            // Same-device trigger (trig_b on anim_b) succeeds.
            assert_eq!(set_anim_trig(anim_b_int, trig_b), S_OK);
            // Duplicate SetAnimationTrigger and SetAbsoluteBeginTime both fail with E_ACCESSDENIED.
            assert_eq!(set_anim_trig(anim_b_int, trig_b), E_ACCESSDENIED);
            assert_eq!(set_begin_b(anim_b, 42), E_ACCESSDENIED);
            // Reset clears trigger so SetAbsoluteBeginTime now succeeds, then SetAnimationTrigger fails.
            assert_eq!(reset_b(anim_b), S_OK);
            assert_eq!(set_begin_b(anim_b, 42), S_OK);
            assert_eq!(set_anim_trig(anim_b_int, trig_b), E_ACCESSDENIED);
            assert_eq!(reset_b(anim_b), S_OK);
            assert_eq!(set_anim_trig(anim_b_int, trig_b), S_OK);

            // Closing handles invalidates subsequent OpenSharedResource without dropping live trig_b.
            assert!(handles::close(h1));
            assert!(handles::close(h2));
            assert_eq!(
                open_shared_b(dev_b_partner, h1, &IID_IDCompositionAnimationTrigger, &mut out_ptr),
                E_HANDLE
            );
            let mut h3: HANDLE = null_mut();
            assert_eq!(open_handle_b(dev_b_partner, trig_b, &mut h3), S_OK);
            assert_eq!(com_call_release(trig_b), 1);
            assert_eq!(set_time_a(trig_a, &t1), S_OK);
            let bound = TRIGGERS.pin(trig_b).unwrap();
            assert_eq!(trigger_handle_info(h3), Some((bound.state.id(), Some(t1))));
            assert!(handles::close(h3));

            com_call_release(anim_b_int);
            com_call_release(anim_b);
            com_call_release(anim_a);
            assert!(TRIGGERS.pin(trig_b).is_none());
            com_call_release(trig_a);
            com_call_release(dev_b_partner);
            com_call_release(dev_b);
            com_call_release(dev_a);
        }
    }
}
