use super::*;
use crate::com::private::PrivateComTable;
use crate::heap::OutputSpan;
use crate::kernel32::memory::callback_generation;
use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
use crate::misc::combase::interface::{CoReleaseMarshalData, MethodWatch};
use crate::misc::combase::CoWaitForMultipleHandles;
use crate::misc::ole32;
use crate::types::INFINITE;
use std::mem::offset_of;
use std::sync::atomic::AtomicBool;

// 3. InternalDoATClassCreate (gATHost dedicated STA CDllHost)
// ===========================================================================

const MAX_AT_HOST_DEPTH: u32 = 16;
const MAX_AT_RELEASE_DEPTH: u32 = MAX_AT_HOST_DEPTH + 4;
const MAX_PENDING_AT_RELEASES: usize = MAX_LIVE_AT_PROXIES * 2;
const MAX_STA_PUMP_BATCH: u32 = 64;

thread_local! {
    static AT_HOST_DEPTH: Cell<u32> = const { Cell::new(0) };
    static LOCAL_SERVER_CALL: Cell<Option<ApartmentId>> = const { Cell::new(None) };
    // Keep every exported reference on its owning STA, including replies
    // still in transit and releases racing the shutdown admission barrier.
    static HOSTED: std::cell::RefCell<Vec<Arc<Mutex<AtProxyInner>>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

// combase 22621.317: ThreadDispatch saves and restores the active server
// call (aacb2/aaccf). A direct call on the worker inherits its outer
// transport; waiting on a reply or dispatching a window message creates none.
struct ServerFrame(Option<ApartmentId>);

impl Drop for ServerFrame {
    fn drop(&mut self) {
        LOCAL_SERVER_CALL.set(self.0);
    }
}

// CallerIsAppContainer (1c86b8) -> CMessageCall::IsClientAppContainer
// (da88c), process-local branch only. Never use an impersonation token.
pub unsafe extern "win64" fn InternalCallerIsAppContainer(out: *mut BOOL) -> HRESULT {
    const RPC_E_CALL_COMPLETE: HRESULT = 0x8001_0117u32 as i32;
    let Some(id) = LOCAL_SERVER_CALL.get() else {
        return RPC_E_CALL_COMPLETE;
    };
    if current_apartment_id() != Some(id) || ole32::thread_state_closing() {
        return RPC_E_CALL_COMPLETE;
    }
    let Ok(span) = output(out) else {
        return E_POINTER;
    };
    let mut value = 0u32;
    let mut bytes = 0u32;
    if crate::advapi32::GetTokenInformation(
        (-4isize) as HANDLE,
        29,
        (&mut value as *mut u32).cast(),
        4,
        &mut bytes,
    ) == FALSE
    {
        return (0x8007_0000 | (crate::teb::last_error() & 0xffff)) as HRESULT;
    }
    if bytes != 4 {
        return E_FAIL;
    }
    if !span.publish(None, || out.write_unaligned(BOOL::from(value != 0))) {
        return E_POINTER;
    }
    S_OK
}

struct AtDepthGuard;

impl AtDepthGuard {
    fn enter(is_release: bool) -> Result<Self, HRESULT> {
        let limit = if is_release {
            MAX_AT_RELEASE_DEPTH
        } else {
            MAX_AT_HOST_DEPTH
        };
        AT_HOST_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= limit {
                return Err(E_UNEXPECTED);
            }
            d.set(cur + 1);
            Ok(Self)
        })
    }
}

impl Drop for AtDepthGuard {
    fn drop(&mut self) {
        AT_HOST_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

// ---------------------------------------------------------------------------
// Checked guest output spans, callback generations & method watches
// ---------------------------------------------------------------------------

#[inline]
pub(super) fn overlaps_proxy(addr: usize, len: usize) -> bool {
    AT_PROXIES.overlaps_any(addr, len)
}

unsafe fn capture_out_ptr(out: *mut *mut c_void) -> Result<OutputSpan, HRESULT> {
    if out.is_null() {
        return Err(E_POINTER);
    }
    OutputSpan::capture(out as usize, size_of::<*mut c_void>(), writable).ok_or(E_POINTER)
}

unsafe fn read_guid_arg(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    check(ptr.cast::<u8>(), size_of::<Guid>(), false).map_err(|_| E_POINTER)?;
    Ok(ptr.read_unaligned())
}

#[derive(Clone, Copy)]
struct ValidatedCallback {
    addr: usize,
    generation: Option<u64>,
    guest_target: bool,
}

impl ValidatedCallback {
    const ZERO: Self = Self {
        addr: 0,
        generation: None,
        guest_target: false,
    };

    fn capture(addr: usize) -> Result<Self, HRESULT> {
        let target = validate_function(addr)?;
        let guest_target = crate::unwind::is_validated_guest_callback_target(target);
        let generation = callback_generation(target);
        if guest_target && generation.is_none() {
            return Err(E_POINTER);
        }
        Ok(Self {
            addr: target,
            generation,
            guest_target,
        })
    }

    fn verify_live(&self) -> Result<usize, HRESULT> {
        if self.addr == 0 {
            return Err(E_POINTER);
        }
        let target = validate_function(self.addr)?;
        if target != self.addr
            || crate::unwind::is_validated_guest_callback_target(target) != self.guest_target
            || callback_generation(target) != self.generation
        {
            return Err(E_POINTER);
        }
        Ok(target)
    }
}

struct WatchedMethods<const N: usize> {
    watch: MethodWatch<N>,
    callbacks: [(usize, ValidatedCallback); N],
}

impl<const N: usize> WatchedMethods<N> {
    unsafe fn capture(object: *mut c_void, slots: [usize; N]) -> Result<Self, HRESULT> {
        if object.is_null() {
            return Err(E_POINTER);
        }
        let watch = MethodWatch::capture(object, slots)?;
        let mut callbacks = [(0usize, ValidatedCallback::ZERO); N];
        for (entry, slot) in callbacks.iter_mut().zip(slots) {
            let target = watch.target(slot)?;
            let cb = ValidatedCallback::capture(target)?;
            *entry = (slot, cb);
        }
        Ok(Self { watch, callbacks })
    }

    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        let target = self.watch.target(slot)?;
        let &(_, cb) = self
            .callbacks
            .iter()
            .find(|(s, _)| *s == slot)
            .ok_or(E_POINTER)?;
        let live = cb.verify_live()?;
        if live != target {
            return Err(E_POINTER);
        }
        Ok(live)
    }

    unsafe fn verify_all_live(&self) -> Result<(), HRESULT> {
        for &(slot, _) in &self.callbacks {
            let _ = self.target(slot)?;
        }
        Ok(())
    }
}

/// Safe RAII owner for temporary COM interfaces (`IMarshal`, etc.) whose
/// `Drop` always re-validates object, vtable, slot 2, and callback generation
/// before calling `Release` (never unvalidated `ComPtr::drop`).
struct WatchedComRef<const N: usize> {
    raw: usize,
    methods: WatchedMethods<N>,
}

impl<const N: usize> WatchedComRef<N> {
    unsafe fn capture(ptr: *mut c_void, slots: [usize; N]) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let methods = WatchedMethods::capture(ptr, slots)?;
        Ok(Self {
            raw: ptr as usize,
            methods,
        })
    }

    #[inline]
    fn raw_u64(&self) -> u64 {
        self.raw as u64
    }

    #[inline]
    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        self.methods.target(slot)
    }
}

impl<const N: usize> Drop for WatchedComRef<N> {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release_fn) = self.methods.target(2) {
                let _ = crate::call_guest8(release_fn, self.raw as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn safe_release_fresh(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(methods) = WatchedMethods::capture(ptr, [2]) {
        if let Ok(release_fn) = methods.target(2) {
            let _ = crate::call_guest8(release_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

struct HostIface {
    raw: usize,
    unk: WatchedMethods<3>,
    cf: Option<WatchedMethods<2>>,
}

impl HostIface {
    unsafe fn capture(ptr: *mut c_void, expect_cf: bool) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_FAIL);
        }
        let unk = WatchedMethods::capture(ptr, [0, 1, 2])?;
        let cf = if expect_cf {
            match WatchedMethods::capture(
                ptr,
                [
                    ICLASS_FACTORY_CREATE_INSTANCE_SLOT,
                    ICLASS_FACTORY_LOCK_SERVER_SLOT,
                ],
            ) {
                Ok(w) => Some(w),
                Err(hr) => {
                    if let Ok(rel) = unk.target(2) {
                        let _ = crate::call_guest8(rel, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
                    }
                    return Err(hr);
                }
            }
        } else {
            None
        };
        Ok(Self {
            raw: ptr as usize,
            unk,
            cf,
        })
    }

    unsafe fn release_on_host(&self) {
        if let Ok(rel) = self.unk.target(2) {
            let _ = crate::call_guest8(rel, self.raw as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// Ensures an in-progress `HostIface` on `gATHost` is never leaked across
/// early error returns or stream marshaling.
struct HostIfaceGuard(Option<HostIface>);

impl HostIfaceGuard {
    fn new(iface: HostIface) -> Self {
        Self(Some(iface))
    }

    fn as_ref(&self) -> Option<&HostIface> {
        self.0.as_ref()
    }

    fn take(&mut self) -> Option<HostIface> {
        self.0.take()
    }
}

impl Drop for HostIfaceGuard {
    fn drop(&mut self) {
        if let Some(iface) = self.0.take() {
            unsafe {
                iface.release_on_host();
            }
        }
    }
}

struct MarshaledStream {
    raw: usize,
    watch: WatchedMethods<1>,
}

impl MarshaledStream {
    unsafe fn capture(stm: *mut c_void) -> Result<Self, HRESULT> {
        if stm.is_null() {
            return Err(E_FAIL);
        }
        let watch = WatchedMethods::capture(stm, [2])?;
        Ok(Self {
            raw: stm as usize,
            watch,
        })
    }

    unsafe fn release_marshal_data_and_stream(self) {
        if self.watch.target(2).is_err() {
            return;
        }
        let _ = CoReleaseMarshalData(self.raw as *mut c_void);
        if let Ok(rel) = self.watch.target(2) {
            let _ = crate::call_guest8(rel, self.raw as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Private ProcessView staging structs (never expose host stack to guest code)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct StagedGetClassObjBuf {
    clsid: Guid,
    iid: Guid,
    out: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StagedQiBuf {
    iid: Guid,
    out: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StagedUnmarshalClassBuf {
    iid: Guid,
    clsid: Guid,
}

unsafe fn stage_view<T: Copy>(val: T) -> Result<ProcessView, HRESULT> {
    let view = ProcessView::new(size_of::<T>()).ok_or(E_OUTOFMEMORY)?;
    view.as_ptr().cast::<T>().write_unaligned(val);
    Ok(view)
}

// ---------------------------------------------------------------------------
// Owned Win32 event + STA-aware CoWait helper
// ---------------------------------------------------------------------------

struct OwnedEvent(usize);

impl OwnedEvent {
    fn new(manual_reset: bool) -> Result<Self, HRESULT> {
        let h = unsafe {
            CreateEventW(
                null_mut(),
                if manual_reset { TRUE } else { FALSE },
                FALSE,
                null(),
            )
        };
        if h.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        Ok(Self(h as usize))
    }

    #[inline]
    fn raw(&self) -> HANDLE {
        self.0 as HANDLE
    }

    #[inline]
    fn set(&self) {
        unsafe {
            let _ = SetEvent(self.raw());
        }
    }
}

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.raw());
        }
    }
}

unsafe fn wait_for_event(event: &OwnedEvent) -> HRESULT {
    let handle = event.raw();
    let mut index = 0u32;
    CoWaitForMultipleHandles(0, INFINITE, 1, &handle, &mut index)
}

// ---------------------------------------------------------------------------
// gATHost dedicated STA worker & bounded queues
// ---------------------------------------------------------------------------

// Until a client claims the stream, its originating STA owns the marshal
// data. A canceled wait only marks it abandoned; a later STA must never
// run CoReleaseMarshalData on behalf of its predecessor.
struct PendingStream {
    owner: std::sync::Weak<AtHostState>,
    abandoned: Arc<AtomicBool>,
}

impl PendingStream {
    unsafe fn stage(stream: MarshaledStream) -> Result<AtMarshalResult, HRESULT> {
        let Some(owner) =
            ready_host().filter(|h| h.apartment.get().copied() == current_apartment_id())
        else {
            stream.release_marshal_data_and_stream();
            return Err(CO_E_NOTINITIALIZED);
        };
        let mut pending = owner.streams.lock().unwrap_or_else(|e| e.into_inner());
        if owner.stopping.load(Ordering::Acquire) || pending.len() >= MAX_LIVE_AT_PROXIES {
            drop(pending);
            stream.release_marshal_data_and_stream();
            return Err(if owner.stopping.load(Ordering::Acquire) {
                CO_E_NOTINITIALIZED
            } else {
                E_OUTOFMEMORY
            });
        }
        let abandoned = Arc::new(AtomicBool::new(false));
        pending.push((Arc::clone(&abandoned), stream));
        Ok(AtMarshalResult::Stream(Self {
            owner: Arc::downgrade(&owner),
            abandoned,
        }))
    }

    fn claim(mut self) -> Option<MarshaledStream> {
        let owner = self.owner.upgrade()?;
        let mut pending = owner.streams.lock().unwrap_or_else(|e| e.into_inner());
        if owner.stopping.load(Ordering::Acquire) {
            return None;
        }
        let i = pending
            .iter()
            .position(|(id, _)| Arc::ptr_eq(id, &self.abandoned))?;
        self.owner = std::sync::Weak::new();
        Some(pending.swap_remove(i).1)
    }
}

impl Drop for PendingStream {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            self.abandoned.store(true, Ordering::Release);
            owner.wake_event.set();
        }
    }
}

enum AtMarshalResult {
    /// Agile/FTM or custom-marshaled object in an inter-thread stream.
    Stream(PendingStream),
    /// Non-agile STA object hosted on `gATHost` behind a `PrivateComTable` proxy.
    Hosted {
        state: Arc<AtProxyState>,
        is_class_factory: bool,
    },
}

enum AtHostOp {
    GetClassObject {
        pfn: ValidatedCallback,
        clsid: Guid,
        iid: Guid,
    },
    QueryInterface {
        state: Arc<AtProxyState>,
        iid: Guid,
    },
    UpgradeClassFactory {
        state: Arc<AtProxyState>,
    },
    CreateInstance {
        state: Arc<AtProxyState>,
        iid: Guid,
    },
    LockServer {
        state: Arc<AtProxyState>,
        f_lock: BOOL,
    },
    ReleaseIfaces(std::sync::Weak<AtHostState>, Arc<Mutex<AtProxyInner>>),
}

impl AtHostOp {
    fn is_release(&self) -> bool {
        matches!(self, Self::ReleaseIfaces(..))
    }
}

enum AtHostReply {
    Marshal(Result<AtMarshalResult, HRESULT>),
    Status(HRESULT),
}

struct AtReplyState {
    result: Option<AtHostReply>,
    abandoned: bool,
}

struct AtReply {
    state: Mutex<AtReplyState>,
    done_event: Arc<OwnedEvent>,
}

struct AtHostRequest {
    op: AtHostOp,
    reply: Arc<AtReply>,
}

#[derive(Default)]
struct AtHostQueues {
    normal: VecDeque<AtHostRequest>,
    releases: VecDeque<AtHostRequest>,
}

impl AtHostQueues {
    fn push_normal(&mut self, req: AtHostRequest) -> Result<(), AtHostRequest> {
        if self.normal.len() >= MAX_PENDING_AT_REQUESTS {
            return Err(req);
        }
        self.normal.push_back(req);
        Ok(())
    }

    fn push_release(&mut self, req: AtHostRequest) -> Result<(), AtHostRequest> {
        if self.releases.len() >= MAX_PENDING_AT_RELEASES {
            return Err(req);
        }
        self.releases.push_back(req);
        Ok(())
    }

    fn pop_next(&mut self) -> Option<AtHostRequest> {
        if let Some(rel) = self.releases.pop_front() {
            Some(rel)
        } else {
            self.normal.pop_front()
        }
    }

    fn has_work(&self) -> bool {
        !self.releases.is_empty() || !self.normal.is_empty()
    }
}

struct AtHostState {
    host_tid: AtomicU32,
    apartment: std::sync::OnceLock<ApartmentId>,
    stopping: AtomicBool,
    stopped: OwnedEvent,
    wake_event: OwnedEvent,
    queues: Mutex<AtHostQueues>,
    streams: Mutex<Vec<(Arc<AtomicBool>, MarshaledStream)>>,
}

struct AtHostInitWait {
    ready_event: Arc<OwnedEvent>,
    generation: std::sync::Weak<AtHostState>,
    worker_tid: u32,
    result_hr: Option<HRESULT>,
}

enum AtHostInitState {
    Uninitialized,
    Starting(Arc<Mutex<AtHostInitWait>>),
    Ready(Arc<AtHostState>),
}

static AT_HOST_INIT: LazyLock<Mutex<AtHostInitState>> =
    LazyLock::new(|| Mutex::new(AtHostInitState::Uninitialized));
static AT_HOST_SPAWN_COUNT: AtomicU32 = AtomicU32::new(0);

fn ready_host() -> Option<Arc<AtHostState>> {
    let init = AT_HOST_INIT.lock().unwrap_or_else(|e| e.into_inner());
    match &*init {
        AtHostInitState::Ready(host) => Some(Arc::clone(host)),
        _ => None,
    }
}

// 22621 ApartmentUninitialize (c43ed), DllHostProcessUninitialize (2581c).
// A host can be MAINSTA, but it must not keep the process initialized after
// its last external STA, MTA user or usage cookie leaves.
pub(in crate::misc::combase) fn request_host_shutdown(retired: ApartmentId) {
    if let Some(host) = ready_host().filter(|h| h.apartment.get() != Some(&retired)) {
        host.stop_if_alone();
    }
}

pub(in crate::misc::combase) fn stop_last_host(retired: ApartmentId) {
    let Some(host) = ready_host() else { return };
    if host.apartment.get() == Some(&retired) {
        return;
    }
    if !host.stop_if_alone()
        || host.host_tid.load(Ordering::Acquire) == unsafe { GetCurrentThreadId() }
    {
        return;
    }
    // Do not wait indefinitely on an abandoned guest callback. Requests
    // cannot join this generation again once shutdown starts.
    unsafe {
        if crate::kernel32::threads::WaitForSingleObject(host.stopped.raw(), 5000) != 0 {
            log::warn!("COM activation host still completing a guest call at shutdown");
        }
    }
}

impl AtHostState {
    unsafe fn release_unclaimed(&self, all: bool) {
        loop {
            let stream = {
                let mut pending = self.streams.lock().unwrap_or_else(|e| e.into_inner());
                let Some(i) = pending
                    .iter()
                    .position(|(flag, _)| all || flag.load(Ordering::Acquire))
                else {
                    break;
                };
                pending.swap_remove(i).1
            };
            stream.release_marshal_data_and_stream();
        }
    }

    fn stop_if_alone(&self) -> bool {
        {
            let registry = super::super::PROXY_REGISTRY
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if registry.users != 1 || self.stopping.swap(true, Ordering::AcqRel) {
                return false;
            }
        }
        self.wake_event.set();
        true
    }
}

// ---------------------------------------------------------------------------
// PrivateComTable-backed AtProxy (slot 0 = IUnknown, slot 1 = IClassFactory)
// ---------------------------------------------------------------------------

struct AtProxyInner {
    primary: Option<Arc<HostIface>>,
    extra_cf: Option<Arc<HostIface>>,
}

struct AtProxyState {
    has_cf: AtomicBool,
    inner: Arc<Mutex<AtProxyInner>>,
    owner: std::sync::Weak<AtHostState>,
}

impl AtProxyState {
    unsafe fn new(primary: HostIface, is_cf: bool) -> Result<Arc<Self>, HRESULT> {
        let Some(owner) =
            ready_host().filter(|h| h.apartment.get().copied() == current_apartment_id())
        else {
            primary.release_on_host();
            return Err(CO_E_NOTINITIALIZED);
        };
        let cf_present = is_cf && primary.cf.is_some();
        let inner = Arc::new(Mutex::new(AtProxyInner {
            primary: Some(Arc::new(primary)),
            extra_cf: None,
        }));
        let recorded = HOSTED.with_borrow_mut(|entries| {
            if entries.len() >= MAX_LIVE_AT_PROXIES + MAX_PENDING_AT_REQUESTS {
                return false;
            }
            entries.push(Arc::clone(&inner));
            true
        });
        if !recorded {
            Self::disconnect(inner);
            return Err(E_OUTOFMEMORY);
        }
        Ok(Arc::new(Self {
            has_cf: AtomicBool::new(cf_present),
            inner,
            owner: Arc::downgrade(&owner),
        }))
    }

    fn connected(&self) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|host| !host.stopping.load(Ordering::Acquire))
            && self.primary_iface().is_some()
    }

    #[inline]
    fn has_cf(&self) -> bool {
        self.has_cf.load(Ordering::Acquire)
    }

    fn primary_iface(&self) -> Option<Arc<HostIface>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.primary.as_ref().map(Arc::clone)
    }

    fn cf_iface(&self) -> Option<Arc<HostIface>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cf) = &inner.extra_cf {
            return Some(Arc::clone(cf));
        }
        if let Some(primary) = &inner.primary {
            if primary.cf.is_some() {
                return Some(Arc::clone(primary));
            }
        }
        None
    }

    /// Installs an upgraded `IClassFactory` host interface if not already set;
    /// returns `Some(duplicate)` if another thread installed one concurrently so
    /// the caller can release the duplicate outside the lock.
    fn install_extra_cf(&self, iface: HostIface) -> Option<HostIface> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let already =
            inner.extra_cf.is_some() || inner.primary.as_ref().is_some_and(|p| p.cf.is_some());
        if already || inner.primary.is_none() {
            return Some(iface);
        }
        inner.extra_cf = Some(Arc::new(iface));
        self.has_cf.store(true, Ordering::Release);
        None
    }
}

impl AtProxyState {
    unsafe fn disconnect(inner: Arc<Mutex<AtProxyInner>>) {
        let refs = {
            let mut inner = inner.lock().unwrap_or_else(|e| e.into_inner());
            [inner.extra_cf.take(), inner.primary.take()]
        };
        for iface in refs.into_iter().flatten() {
            iface.release_on_host();
        }
    }
}

impl Drop for AtProxyState {
    fn drop(&mut self) {
        if self.connected() {
            unsafe {
                let _ = dispatch_to_at_host(AtHostOp::ReleaseIfaces(
                    self.owner.clone(),
                    Arc::clone(&self.inner),
                ));
            }
        }
    }
}

static AT_PROXIES: LazyLock<PrivateComTable<AtProxyState, 2>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_AT_PROXIES));

fn at_proxy_unk_vtbl() -> *const usize {
    static VTBL: [crate::Ptr; 3] = [
        crate::Ptr(at_proxy_unk_qi as *const ()),
        crate::Ptr(at_proxy_unk_add_ref as *const ()),
        crate::Ptr(at_proxy_unk_release as *const ()),
    ];
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| crate::com::register_static_ptr_slice(&VTBL));
    VTBL.as_ptr().cast()
}

fn at_proxy_cf_vtbl() -> *const usize {
    static VTBL: [crate::Ptr; 5] = [
        crate::Ptr(at_proxy_cf_qi as *const ()),
        crate::Ptr(at_proxy_cf_add_ref as *const ()),
        crate::Ptr(at_proxy_cf_release as *const ()),
        crate::Ptr(at_proxy_cf_create_instance as *const ()),
        crate::Ptr(at_proxy_cf_lock_server as *const ()),
    ];
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| crate::com::register_static_ptr_slice(&VTBL));
    VTBL.as_ptr().cast()
}

#[inline]
fn proxy_base_from_cf(this: *mut c_void) -> Option<*mut c_void> {
    (this as usize)
        .checked_sub(size_of::<usize>())
        .filter(|&b| b != 0)
        .map(|b| b as *mut c_void)
}

#[inline]
fn proxy_cf_from_base(base: *mut c_void) -> *mut c_void {
    (base as usize + size_of::<usize>()) as *mut c_void
}

// ---------------------------------------------------------------------------
// Host-side execution (runs strictly on gATHost's STA thread, lock-free)
// ---------------------------------------------------------------------------

unsafe fn is_agile_or_ftm_on_host(iface: &HostIface, iid: &Guid) -> Result<bool, HRESULT> {
    // 1. QueryInterface(IID_IAgileObject)
    {
        let qi_fn = iface.unk.target(0)?;
        let staged = stage_view(StagedQiBuf {
            iid: IID_IAgileObject,
            out: null_mut(),
        })?;
        let base = staged.as_ptr().cast::<u8>();
        let iid_ptr = base.add(offset_of!(StagedQiBuf, iid)) as u64;
        let out_ptr = base.add(offset_of!(StagedQiBuf, out)) as u64;
        let hr =
            crate::call_guest8(qi_fn, iface.raw as u64, iid_ptr, out_ptr, 0, 0, 0, 0, 0) as HRESULT;
        let out = base
            .add(offset_of!(StagedQiBuf, out))
            .cast::<*mut c_void>()
            .read_unaligned();
        drop(staged);
        if hr == S_OK && !out.is_null() {
            safe_release_fresh(out);
            iface.unk.verify_all_live()?;
            return Ok(true);
        }
        iface.unk.verify_all_live()?;
    }

    // 2. QueryInterface(IID_IMarshal) -> IMarshal::GetUnmarshalClass
    {
        let qi_fn = iface.unk.target(0)?;
        let staged = stage_view(StagedQiBuf {
            iid: IID_IMarshal,
            out: null_mut(),
        })?;
        let base = staged.as_ptr().cast::<u8>();
        let iid_ptr = base.add(offset_of!(StagedQiBuf, iid)) as u64;
        let out_ptr = base.add(offset_of!(StagedQiBuf, out)) as u64;
        let hr =
            crate::call_guest8(qi_fn, iface.raw as u64, iid_ptr, out_ptr, 0, 0, 0, 0, 0) as HRESULT;
        let marshal_raw = base
            .add(offset_of!(StagedQiBuf, out))
            .cast::<*mut c_void>()
            .read_unaligned();
        drop(staged);
        if hr == S_OK && !marshal_raw.is_null() {
            let is_ftm =
                match WatchedComRef::capture(marshal_raw, [2, IMARSHAL_GET_UNMARSHAL_CLASS_SLOT]) {
                    Ok(marshal_ref) => {
                        let mut ftm = false;
                        if let Ok(get_clsid) = marshal_ref.target(IMARSHAL_GET_UNMARSHAL_CLASS_SLOT)
                        {
                            if let Ok(uc_view) = stage_view(StagedUnmarshalClassBuf {
                                iid: *iid,
                                clsid: Guid::ZERO,
                            }) {
                                let uc_base = uc_view.as_ptr().cast::<u8>();
                                let uc_iid =
                                    uc_base.add(offset_of!(StagedUnmarshalClassBuf, iid)) as u64;
                                let uc_clsid =
                                    uc_base.add(offset_of!(StagedUnmarshalClassBuf, clsid)) as u64;
                                let hr_uc = crate::call_guest8(
                                    get_clsid,
                                    marshal_ref.raw_u64(),
                                    uc_iid,
                                    iface.raw as u64,
                                    MSHCTX_INPROC as u64,
                                    0,
                                    MSHLFLAGS_NORMAL as u64,
                                    uc_clsid,
                                    0,
                                ) as HRESULT;
                                let clsid = uc_base
                                    .add(offset_of!(StagedUnmarshalClassBuf, clsid))
                                    .cast::<Guid>()
                                    .read_unaligned();
                                drop(uc_view);
                                if hr_uc >= 0 && clsid == CLSID_INPROC_FREE_MARSHALER {
                                    ftm = true;
                                }
                            }
                        }
                        // `marshal_ref` drops here, re-validating slot 2 before calling Release.
                        drop(marshal_ref);
                        ftm
                    }
                    Err(_) => {
                        safe_release_fresh(marshal_raw);
                        false
                    }
                };
            iface.unk.verify_all_live()?;
            if is_ftm {
                return Ok(true);
            }
        } else {
            iface.unk.verify_all_live()?;
        }
    }

    Ok(false)
}

/// Runs strictly ON `gATHost`'s STA thread. Consumes one ref on `raw_obj` (either
/// transferring it into a stream / hosted proxy or releasing it safely on error).
unsafe fn marshal_from_host(raw_obj: *mut c_void, iid: Guid) -> Result<AtMarshalResult, HRESULT> {
    if raw_obj.is_null() {
        return Err(E_FAIL);
    }
    let expect_cf = iid == IID_IClassFactory;
    let mut guard = HostIfaceGuard::new(HostIface::capture(raw_obj, expect_cf)?);

    let agile_or_ftm = {
        let iface = guard.as_ref().ok_or(E_FAIL)?;
        is_agile_or_ftm_on_host(iface, &iid)?
    };

    if agile_or_ftm {
        let raw_ptr = {
            let iface = guard.as_ref().ok_or(E_FAIL)?;
            iface.unk.verify_all_live()?;
            iface.raw as *mut c_void
        };
        let mut stm: *mut c_void = null_mut();
        let hr = CoMarshalInterThreadInterfaceInStream(&iid, raw_ptr, &mut stm);
        // `guard` drops here, re-validating slot 2 before calling Release.
        drop(guard);
        if hr < 0 || stm.is_null() {
            if !stm.is_null() {
                safe_release_fresh(stm);
            }
            return Err(if hr < 0 { hr } else { E_FAIL });
        }
        let stream = match MarshaledStream::capture(stm) {
            Ok(s) => s,
            Err(e) => {
                let _ = CoReleaseMarshalData(stm);
                safe_release_fresh(stm);
                return Err(e);
            }
        };
        return PendingStream::stage(stream);
    }

    if iid == IID_IClassFactory || iid == IID_IUnknown {
        let iface = guard.take().ok_or(E_FAIL)?;
        if let Err(hr) = iface.unk.verify_all_live() {
            iface.release_on_host();
            return Err(hr);
        }
        if expect_cf {
            if let Some(cf_w) = &iface.cf {
                if let Err(hr) = cf_w.verify_all_live() {
                    iface.release_on_host();
                    return Err(hr);
                }
            } else {
                iface.release_on_host();
                return Err(E_NOINTERFACE);
            }
        }
        return Ok(AtMarshalResult::Hosted {
            state: AtProxyState::new(iface, expect_cf)?,
            is_class_factory: expect_cf,
        });
    }

    // Non-agile arbitrary interface: attempt standard inter-thread stream (succeeds
    // if custom marshaler supports it; otherwise caller's unmarshal returns
    // RPC_E_WRONG_THREAD honestly).
    let raw_ptr = {
        let iface = guard.as_ref().ok_or(E_FAIL)?;
        iface.unk.verify_all_live()?;
        iface.raw as *mut c_void
    };
    let mut stm: *mut c_void = null_mut();
    let hr = CoMarshalInterThreadInterfaceInStream(&iid, raw_ptr, &mut stm);
    drop(guard);
    if hr < 0 || stm.is_null() {
        if !stm.is_null() {
            safe_release_fresh(stm);
        }
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    let stream = match MarshaledStream::capture(stm) {
        Ok(s) => s,
        Err(e) => {
            let _ = CoReleaseMarshalData(stm);
            safe_release_fresh(stm);
            return Err(e);
        }
    };
    PendingStream::stage(stream)
}

unsafe fn execute_at_host_op(op: AtHostOp) -> AtHostReply {
    match op {
        AtHostOp::GetClassObject { pfn, clsid, iid } => {
            let Ok(target) = pfn.verify_live() else {
                return AtHostReply::Marshal(Err(E_POINTER));
            };
            let Ok(staged) = stage_view(StagedGetClassObjBuf {
                clsid,
                iid,
                out: null_mut(),
            }) else {
                return AtHostReply::Marshal(Err(E_OUTOFMEMORY));
            };
            let base = staged.as_ptr().cast::<u8>();
            let clsid_ptr = base.add(offset_of!(StagedGetClassObjBuf, clsid)) as u64;
            let iid_ptr = base.add(offset_of!(StagedGetClassObjBuf, iid)) as u64;
            let out_ptr = base.add(offset_of!(StagedGetClassObjBuf, out)) as u64;
            let hr =
                crate::call_guest8(target, clsid_ptr, iid_ptr, out_ptr, 0, 0, 0, 0, 0) as HRESULT;
            let raw_obj = base
                .add(offset_of!(StagedGetClassObjBuf, out))
                .cast::<*mut c_void>()
                .read_unaligned();
            drop(staged);
            if hr < 0 {
                return AtHostReply::Marshal(Err(hr));
            }
            AtHostReply::Marshal(marshal_from_host(raw_obj, iid))
        }
        AtHostOp::QueryInterface { state, iid } => {
            let Some(iface) = state.primary_iface() else {
                return AtHostReply::Marshal(Err(E_INVALIDARG));
            };
            let Ok(qi_fn) = iface.unk.target(0) else {
                return AtHostReply::Marshal(Err(E_POINTER));
            };
            let Ok(staged) = stage_view(StagedQiBuf {
                iid,
                out: null_mut(),
            }) else {
                return AtHostReply::Marshal(Err(E_OUTOFMEMORY));
            };
            let base = staged.as_ptr().cast::<u8>();
            let iid_ptr = base.add(offset_of!(StagedQiBuf, iid)) as u64;
            let out_ptr = base.add(offset_of!(StagedQiBuf, out)) as u64;
            let hr = crate::call_guest8(qi_fn, iface.raw as u64, iid_ptr, out_ptr, 0, 0, 0, 0, 0)
                as HRESULT;
            let out = base
                .add(offset_of!(StagedQiBuf, out))
                .cast::<*mut c_void>()
                .read_unaligned();
            drop(staged);
            if hr < 0 {
                return AtHostReply::Marshal(Err(hr));
            }
            AtHostReply::Marshal(marshal_from_host(out, iid))
        }
        AtHostOp::UpgradeClassFactory { state } => {
            if state.has_cf() {
                return AtHostReply::Status(S_OK);
            }
            let Some(iface) = state.primary_iface() else {
                return AtHostReply::Status(E_INVALIDARG);
            };
            let Ok(qi_fn) = iface.unk.target(0) else {
                return AtHostReply::Status(E_POINTER);
            };
            let Ok(staged) = stage_view(StagedQiBuf {
                iid: IID_IClassFactory,
                out: null_mut(),
            }) else {
                return AtHostReply::Status(E_OUTOFMEMORY);
            };
            let base = staged.as_ptr().cast::<u8>();
            let iid_ptr = base.add(offset_of!(StagedQiBuf, iid)) as u64;
            let out_ptr = base.add(offset_of!(StagedQiBuf, out)) as u64;
            let hr = crate::call_guest8(qi_fn, iface.raw as u64, iid_ptr, out_ptr, 0, 0, 0, 0, 0)
                as HRESULT;
            let out_cf = base
                .add(offset_of!(StagedQiBuf, out))
                .cast::<*mut c_void>()
                .read_unaligned();
            drop(staged);
            if hr < 0 {
                return AtHostReply::Status(hr);
            }
            if out_cf.is_null() {
                return AtHostReply::Status(E_NOINTERFACE);
            }
            let cf_iface = match HostIface::capture(out_cf, true) {
                Ok(h) => h,
                Err(e) => return AtHostReply::Status(e),
            };
            if let Some(dup) = state.install_extra_cf(cf_iface) {
                dup.release_on_host();
            }
            AtHostReply::Status(S_OK)
        }
        AtHostOp::CreateInstance { state, iid } => {
            let Some(cf_iface) = state.cf_iface() else {
                return AtHostReply::Marshal(Err(E_NOINTERFACE));
            };
            let Some(cf_watch) = cf_iface.cf.as_ref() else {
                return AtHostReply::Marshal(Err(E_NOINTERFACE));
            };
            let Ok(create_fn) = cf_watch.target(ICLASS_FACTORY_CREATE_INSTANCE_SLOT) else {
                return AtHostReply::Marshal(Err(E_POINTER));
            };
            let Ok(staged) = stage_view(StagedQiBuf {
                iid,
                out: null_mut(),
            }) else {
                return AtHostReply::Marshal(Err(E_OUTOFMEMORY));
            };
            let base = staged.as_ptr().cast::<u8>();
            let iid_ptr = base.add(offset_of!(StagedQiBuf, iid)) as u64;
            let out_ptr = base.add(offset_of!(StagedQiBuf, out)) as u64;
            let hr = crate::call_guest8(
                create_fn,
                cf_iface.raw as u64,
                0, // pUnkOuter == NULL
                iid_ptr,
                out_ptr,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            let out = base
                .add(offset_of!(StagedQiBuf, out))
                .cast::<*mut c_void>()
                .read_unaligned();
            drop(staged);
            if hr < 0 {
                return AtHostReply::Marshal(Err(hr));
            }
            AtHostReply::Marshal(marshal_from_host(out, iid))
        }
        AtHostOp::LockServer { state, f_lock } => {
            let Some(cf_iface) = state.cf_iface() else {
                return AtHostReply::Status(E_NOINTERFACE);
            };
            let Some(cf_watch) = cf_iface.cf.as_ref() else {
                return AtHostReply::Status(E_NOINTERFACE);
            };
            let Ok(lock_fn) = cf_watch.target(ICLASS_FACTORY_LOCK_SERVER_SLOT) else {
                return AtHostReply::Status(E_POINTER);
            };
            let hr = crate::call_guest8(
                lock_fn,
                cf_iface.raw as u64,
                f_lock as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            AtHostReply::Status(hr)
        }
        AtHostOp::ReleaseIfaces(_, inner) => {
            let owned = HOSTED.with_borrow_mut(|entries| {
                let index = entries.iter().position(|v| Arc::ptr_eq(v, &inner))?;
                Some(entries.swap_remove(index))
            });
            if let Some(owned) = owned {
                AtProxyState::disconnect(owned);
            }
            AtHostReply::Status(S_OK)
        }
    }
}

unsafe fn complete_at_request(reply: Arc<AtReply>, res: AtHostReply) {
    let abandoned_res = {
        let mut st = reply.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.abandoned {
            Some(res)
        } else {
            st.result = Some(res);
            None
        }
    };
    reply.done_event.set();
    drop(abandoned_res);
}

unsafe fn at_host_worker_loop(host: &AtHostState) {
    const PM_NOYIELD: u32 = 2;
    let wake_handle = host.wake_event.raw();
    loop {
        // 1. Drain all queued requests (releases prioritized) with zero locks held
        //    across execution.
        loop {
            let next = {
                let mut q = host.queues.lock().unwrap_or_else(|e| e.into_inner());
                q.pop_next()
            };
            let Some(req) = next else {
                break;
            };
            let _depth = AtDepthGuard::enter(req.op.is_release());
            let res = {
                let apt = current_apartment_id().filter(|id| matches!(id, ApartmentId::Sta(_)));
                let _frame = ServerFrame(LOCAL_SERVER_CALL.replace(apt));
                execute_at_host_op(req.op)
            };
            drop(_depth);
            complete_at_request(req.reply, res);
        }

        host.release_unclaimed(false);
        if host.stopping.load(Ordering::Acquire) {
            // Pair with the queue lock at admission, including requests
            // which raced the last caller's cancellation.
            if host
                .queues
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .has_work()
            {
                continue;
            }
            host.release_unclaimed(true);
            for inner in HOSTED.take() {
                AtProxyState::disconnect(inner);
            }
            return;
        }

        // 2. Pump pending STA messages on gATHost in a bounded batch. Ignore WM_QUIT
        //    so a guest PostQuitMessage cannot terminate the shared STA host.
        let mut msg = MSG::default();
        let mut pumped = 0u32;
        while pumped < MAX_STA_PUMP_BATCH
            && PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE | PM_NOYIELD) != FALSE
        {
            pumped += 1;
            if msg.message == wm::QUIT || super::super::surrogate500::translate(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // 3. Re-check queue before parking.
        let has_work = {
            let q = host.queues.lock().unwrap_or_else(|e| e.into_inner());
            q.has_work()
        };
        if has_work || host.stopping.load(Ordering::Acquire) || pumped >= MAX_STA_PUMP_BATCH {
            continue;
        }

        // 4. Park until either a new request signals `wake_event` or an STA message arrives.
        let _ = MsgWaitForMultipleObjectsEx(1, &wake_handle, INFINITE, QS_ALLINPUT, 0);
    }
}

/// Ensures `AT_HOST_INIT` never remains stuck in `Starting` if the spawned
/// worker fails initialization or exits unexpectedly before publishing.
struct WorkerInitGuard {
    wait_slot: Arc<Mutex<AtHostInitWait>>,
    published: bool,
}

impl Drop for WorkerInitGuard {
    fn drop(&mut self) {
        if !self.published {
            let mut init = AT_HOST_INIT.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(&*init, AtHostInitState::Starting(slot) if Arc::ptr_eq(slot, &self.wait_slot))
            {
                *init = AtHostInitState::Uninitialized;
            }
            drop(init);
            let ev = {
                let mut w = self.wait_slot.lock().unwrap_or_else(|e| e.into_inner());
                if w.result_hr.is_none() {
                    w.result_hr = Some(E_FAIL);
                }
                Arc::clone(&w.ready_event)
            };
            ev.set();
        }
    }
}

fn wait_for_start(slot: &Mutex<AtHostInitWait>, cur_tid: u32) -> Result<Arc<AtHostState>, HRESULT> {
    let ready = {
        let w = slot.lock().unwrap_or_else(|e| e.into_inner());
        if cur_tid != 0 && w.worker_tid == cur_tid {
            return Err(E_UNEXPECTED);
        }
        Arc::clone(&w.ready_event)
    };
    let hr = unsafe { wait_for_event(&ready) };
    if hr < 0 {
        return Err(hr);
    }
    // The modal wait can run guest code that tears down and recreates COM.
    // Only accept the generation that actually signalled our event.
    let w = slot.lock().unwrap_or_else(|e| e.into_inner());
    let hr = w.result_hr.unwrap_or(E_FAIL);
    if hr < 0 {
        return Err(hr);
    }
    w.generation
        .upgrade()
        .filter(|h| !h.stopping.load(Ordering::Acquire))
        .ok_or(CO_E_NOTINITIALIZED)
}

fn ensure_at_host() -> Result<Arc<AtHostState>, HRESULT> {
    let cur_tid = unsafe { GetCurrentThreadId() };

    for _attempt in 0..2 {
        enum Action {
            Ready(Arc<AtHostState>),
            Wait(Arc<Mutex<AtHostInitWait>>),
            Spawn {
                state: Arc<AtHostState>,
                wait_slot: Arc<Mutex<AtHostInitWait>>,
            },
        }

        let action = {
            let mut init = AT_HOST_INIT.lock().unwrap_or_else(|e| e.into_inner());
            match &*init {
                AtHostInitState::Ready(host) => Action::Ready(Arc::clone(host)),
                AtHostInitState::Starting(wait_slot) => Action::Wait(Arc::clone(wait_slot)),
                AtHostInitState::Uninitialized => {
                    let wake_event = OwnedEvent::new(false)?;
                    let ready_event = Arc::new(OwnedEvent::new(true)?);
                    let state = Arc::new(AtHostState {
                        host_tid: AtomicU32::new(0),
                        apartment: std::sync::OnceLock::new(),
                        stopping: AtomicBool::new(false),
                        stopped: OwnedEvent::new(true)?,
                        wake_event,
                        queues: Mutex::new(AtHostQueues::default()),
                        streams: Mutex::new(Vec::new()),
                    });
                    let wait_slot = Arc::new(Mutex::new(AtHostInitWait {
                        ready_event,
                        generation: Arc::downgrade(&state),
                        worker_tid: 0,
                        result_hr: None,
                    }));
                    *init = AtHostInitState::Starting(Arc::clone(&wait_slot));
                    Action::Spawn { state, wait_slot }
                }
            }
        };

        match action {
            Action::Ready(host) => {
                if !host.stopping.load(Ordering::Acquire) {
                    return Ok(host);
                }
                if cur_tid == host.host_tid.load(Ordering::Acquire)
                    || unsafe {
                        crate::kernel32::threads::WaitForSingleObject(host.stopped.raw(), 5000)
                    } != 0
                {
                    return Err(CO_E_NOTINITIALIZED);
                }
            }
            Action::Wait(wait_slot) => return wait_for_start(&wait_slot, cur_tid),
            Action::Spawn { state, wait_slot } => {
                let worker_state = Arc::clone(&state);
                let worker_wait = Arc::clone(&wait_slot);
                let ready_event = {
                    let w = wait_slot.lock().unwrap_or_else(|e| e.into_inner());
                    Arc::clone(&w.ready_event)
                };

                // Spawn suspended so `worker_tid` is published in `wait_slot` before
                // `DLL_THREAD_ATTACH` or the worker body runs, preventing self-deadlock
                // and guaranteeing strictly one worker with zero orphans.
                let spawn_res = crate::thread::spawn(
                    Box::new(move || unsafe {
                        let mut guard = WorkerInitGuard {
                            wait_slot: worker_wait,
                            published: false,
                        };
                        let init_hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
                        if init_hr < 0 {
                            guard
                                .wait_slot
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .result_hr = Some(init_hr);
                            return 0;
                        }
                        let tid = GetCurrentThreadId();
                        worker_state.host_tid.store(tid, Ordering::Release);
                        let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
                            ole32::CoUninitialize();
                            return 0;
                        };
                        let _ = worker_state.apartment.set(id);
                        {
                            let mut init = AT_HOST_INIT.lock().unwrap_or_else(|e| e.into_inner());
                            if !matches!(&*init, AtHostInitState::Starting(slot) if Arc::ptr_eq(slot, &guard.wait_slot))
                            {
                                drop(init);
                                ole32::CoUninitialize();
                                return 0;
                            }
                            *init = AtHostInitState::Ready(Arc::clone(&worker_state));
                        }
                        let ev = {
                            let mut w = guard.wait_slot.lock().unwrap_or_else(|e| e.into_inner());
                            w.result_hr = Some(init_hr);
                            Arc::clone(&w.ready_event)
                        };
                        guard.published = true;
                        // The caller can retire during the initialization wait.
                        worker_state.stop_if_alone();
                        ev.set();
                        drop(guard);

                        at_host_worker_loop(&worker_state);
                        ole32::CoUninitialize();
                        {
                            let mut init = AT_HOST_INIT.lock().unwrap_or_else(|e| e.into_inner());
                            if matches!(&*init, AtHostInitState::Ready(h) if Arc::ptr_eq(h, &worker_state))
                            {
                                *init = AtHostInitState::Uninitialized;
                            }
                        }
                        worker_state.stopped.set();
                        0
                    }),
                    0,
                    true,
                    false,
                );

                let thread_obj = match spawn_res {
                    Ok(t) => {
                        AT_HOST_SPAWN_COUNT.fetch_add(1, Ordering::AcqRel);
                        t
                    }
                    Err(_) => {
                        {
                            let mut init = AT_HOST_INIT.lock().unwrap_or_else(|e| e.into_inner());
                            if matches!(&*init, AtHostInitState::Starting(slot) if Arc::ptr_eq(slot, &wait_slot))
                            {
                                *init = AtHostInitState::Uninitialized;
                            }
                        }
                        {
                            let mut w = wait_slot.lock().unwrap_or_else(|e| e.into_inner());
                            w.result_hr = Some(E_OUTOFMEMORY);
                        }
                        ready_event.set();
                        return Err(E_OUTOFMEMORY);
                    }
                };

                let wtid = thread_obj.tid.load(Ordering::Acquire) as u32;
                wait_slot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .worker_tid = wtid;
                thread_obj.resume();

                return wait_for_start(&wait_slot, cur_tid);
            }
        }
    }

    Err(CO_E_NOTINITIALIZED)
}

unsafe fn dispatch_to_at_host(op: AtHostOp) -> Result<AtHostReply, HRESULT> {
    let is_release = op.is_release();
    let _depth = AtDepthGuard::enter(is_release)?;
    let caller = current_apartment_id();
    let host = match &op {
        AtHostOp::GetClassObject { .. } => ensure_at_host()?,
        AtHostOp::QueryInterface { state, .. }
        | AtHostOp::UpgradeClassFactory { state }
        | AtHostOp::CreateInstance { state, .. }
        | AtHostOp::LockServer { state, .. } => state.owner.upgrade().ok_or(CO_E_NOTINITIALIZED)?,
        AtHostOp::ReleaseIfaces(owner, _) => owner.upgrade().ok_or(CO_E_NOTINITIALIZED)?,
    };
    if !is_release && caller != current_apartment_id() {
        return Err(CO_E_NOTINITIALIZED);
    }
    let cur_tid = GetCurrentThreadId();
    if cur_tid != 0 && cur_tid == host.host_tid.load(Ordering::Acquire) {
        if host.stopping.load(Ordering::Acquire) && !is_release {
            return Err(CO_E_NOTINITIALIZED);
        }
        return Ok(execute_at_host_op(op));
    }

    let done_event = Arc::new(OwnedEvent::new(true)?);
    let reply = Arc::new(AtReply {
        state: Mutex::new(AtReplyState {
            result: None,
            abandoned: false,
        }),
        done_event: Arc::clone(&done_event),
    });

    {
        let mut q = host.queues.lock().unwrap_or_else(|e| e.into_inner());
        if host.stopping.load(Ordering::Acquire) {
            return Err(CO_E_NOTINITIALIZED);
        }
        let req = AtHostRequest {
            op,
            reply: Arc::clone(&reply),
        };
        let pushed = if is_release {
            q.push_release(req)
        } else {
            q.push_normal(req)
        };
        drop(q);
        if pushed.is_err() {
            return Err(E_OUTOFMEMORY);
        }
    }
    host.wake_event.set();

    let wait_hr = wait_for_event(&done_event);
    if wait_hr < 0 || (!is_release && caller != current_apartment_id()) {
        let late_res = {
            let mut st = reply.state.lock().unwrap_or_else(|e| e.into_inner());
            st.abandoned = true;
            st.result.take()
        };
        drop(late_res);
        return Err(if wait_hr < 0 {
            wait_hr
        } else {
            CO_E_NOTINITIALIZED
        });
    }

    let mut st = reply.state.lock().unwrap_or_else(|e| e.into_inner());
    st.result.take().ok_or(E_FAIL)
}

unsafe fn materialize_at_result(
    res: AtMarshalResult,
    iid: &Guid,
    ppv: *mut *mut c_void,
    out_span: &OutputSpan,
) -> HRESULT {
    match res {
        AtMarshalResult::Stream(stm) => {
            let Some(stm) = stm.claim() else {
                return CO_E_NOTINITIALIZED;
            };
            let mut local_iface: *mut c_void = null_mut();
            let hr = CoGetInterfaceAndReleaseStream(stm.raw as *mut c_void, iid, &mut local_iface);
            if hr < 0 {
                return hr;
            }
            if local_iface.is_null() {
                return E_FAIL;
            }
            if !out_span.publish(None, || ppv.write_unaligned(local_iface)) {
                safe_release_fresh(local_iface);
                return E_POINTER;
            }
            S_OK
        }
        AtMarshalResult::Hosted {
            state,
            is_class_factory,
        } => {
            if !state.connected() {
                return CO_E_NOTINITIALIZED;
            }
            let base = match AT_PROXIES
                .alloc_interfaces([at_proxy_unk_vtbl(), at_proxy_cf_vtbl()], state)
            {
                Ok(b) => b,
                // On E_OUTOFMEMORY, `state` drops and releases `iface` on gATHost.
                Err(hr) => return hr,
            };
            let exposed = if is_class_factory {
                proxy_cf_from_base(base)
            } else {
                base
            };
            if !out_span.publish(None, || ppv.write_unaligned(exposed)) {
                let (_, removed) = AT_PROXIES.release(base);
                drop(removed);
                return E_POINTER;
            }
            S_OK
        }
    }
}

// ---------------------------------------------------------------------------
// AtProxy IUnknown (slot 0) and IClassFactory (slot 1) methods
// ---------------------------------------------------------------------------

unsafe fn at_proxy_qi_common(
    base: *mut c_void,
    from_cf: bool,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_span) = capture_out_ptr(ppv) else {
        return E_POINTER;
    };
    let iid = match read_guid_arg(riid) {
        Ok(iid) => iid,
        Err(hr) => {
            let _ = out_span.publish(None, || ppv.write_unaligned(null_mut()));
            return hr;
        }
    };
    if !out_span.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let Some(state) = AT_PROXIES.pin(base) else {
        return E_INVALIDARG;
    };
    if !state.connected() {
        return CO_E_NOTINITIALIZED;
    }
    if from_cf && !state.has_cf() {
        return E_INVALIDARG;
    }

    // Canonical IUnknown identity: both slot 0 and slot 1 always return `base`.
    if iid == IID_IUnknown {
        if AT_PROXIES.add_ref_pinned(base, &state) == 0 {
            return if AT_PROXIES.contains(base as usize) {
                E_OUTOFMEMORY
            } else {
                E_INVALIDARG
            };
        }
        if !out_span.publish(None, || ppv.write_unaligned(base)) {
            AT_PROXIES.release_pinned(base, &state);
            return E_POINTER;
        }
        return S_OK;
    }

    // Canonical IClassFactory identity: always slot 1 (`base + size_of::<usize>()`).
    if iid == IID_IClassFactory {
        if !state.has_cf() {
            match dispatch_to_at_host(AtHostOp::UpgradeClassFactory {
                state: Arc::clone(&state),
            }) {
                Ok(AtHostReply::Status(S_OK)) => {}
                Ok(AtHostReply::Status(hr)) => return hr,
                Ok(AtHostReply::Marshal(Err(hr))) => return hr,
                Ok(AtHostReply::Marshal(Ok(m))) => {
                    drop(m);
                    return E_FAIL;
                }
                Err(hr) => return hr,
            }
        }
        if !state.connected() {
            return CO_E_NOTINITIALIZED;
        }
        if AT_PROXIES.add_ref_pinned(base, &state) == 0 {
            return if AT_PROXIES.contains(base as usize) {
                E_OUTOFMEMORY
            } else {
                E_INVALIDARG
            };
        }
        let cf_ptr = proxy_cf_from_base(base);
        if !out_span.publish(None, || ppv.write_unaligned(cf_ptr)) {
            AT_PROXIES.release_pinned(base, &state);
            return E_POINTER;
        }
        return S_OK;
    }

    match dispatch_to_at_host(AtHostOp::QueryInterface { state, iid }) {
        Ok(AtHostReply::Marshal(Ok(m))) => materialize_at_result(m, &iid, ppv, &out_span),
        Ok(AtHostReply::Marshal(Err(hr))) => hr,
        Ok(AtHostReply::Status(hr)) => hr,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn at_proxy_unk_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    at_proxy_qi_common(this, false, riid, ppv)
}

unsafe extern "win64" fn at_proxy_unk_add_ref(this: *mut c_void) -> u32 {
    let Some(state) = AT_PROXIES.pin(this).filter(|s| s.connected()) else {
        return 0;
    };
    AT_PROXIES.add_ref_pinned(this, &state)
}

unsafe extern "win64" fn at_proxy_unk_release(this: *mut c_void) -> u32 {
    let (rem, removed) = AT_PROXIES.release(this);
    drop(removed);
    rem
}

unsafe extern "win64" fn at_proxy_cf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = proxy_base_from_cf(this) else {
        if let Ok(out_span) = capture_out_ptr(ppv) {
            let _ = out_span.publish(None, || ppv.write_unaligned(null_mut()));
        }
        return E_INVALIDARG;
    };
    at_proxy_qi_common(base, true, riid, ppv)
}

unsafe extern "win64" fn at_proxy_cf_add_ref(this: *mut c_void) -> u32 {
    let Some(base) = proxy_base_from_cf(this) else {
        return 0;
    };
    let Some(state) = AT_PROXIES.pin(base) else {
        return 0;
    };
    if !state.connected() || !state.has_cf() {
        return 0;
    }
    AT_PROXIES.add_ref_pinned(base, &state)
}

unsafe extern "win64" fn at_proxy_cf_release(this: *mut c_void) -> u32 {
    let Some(base) = proxy_base_from_cf(this) else {
        return 0;
    };
    let Some(state) = AT_PROXIES.pin(base).filter(|s| s.has_cf()) else {
        return 0;
    };
    AT_PROXIES.release_pinned_count(base, &state)
}

unsafe extern "win64" fn at_proxy_cf_create_instance(
    this: *mut c_void,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_span) = capture_out_ptr(ppv) else {
        return E_POINTER;
    };
    let iid = match read_guid_arg(riid) {
        Ok(iid) => iid,
        Err(hr) => {
            let _ = out_span.publish(None, || ppv.write_unaligned(null_mut()));
            return hr;
        }
    };
    if !out_span.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let Some(base) = proxy_base_from_cf(this) else {
        return E_INVALIDARG;
    };
    let Some(state) = AT_PROXIES.pin(base) else {
        return E_INVALIDARG;
    };
    if !state.has_cf() {
        return E_NOINTERFACE;
    }
    if !state.connected() {
        return CO_E_NOTINITIALIZED;
    }
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    match dispatch_to_at_host(AtHostOp::CreateInstance { state, iid }) {
        Ok(AtHostReply::Marshal(Ok(m))) => materialize_at_result(m, &iid, ppv, &out_span),
        Ok(AtHostReply::Marshal(Err(hr))) => hr,
        Ok(AtHostReply::Status(hr)) => hr,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn at_proxy_cf_lock_server(this: *mut c_void, f_lock: BOOL) -> HRESULT {
    let Some(base) = proxy_base_from_cf(this) else {
        return E_INVALIDARG;
    };
    let Some(state) = AT_PROXIES.pin(base) else {
        return E_INVALIDARG;
    };
    if !state.has_cf() {
        return E_NOINTERFACE;
    }
    if !state.connected() {
        return CO_E_NOTINITIALIZED;
    }
    match dispatch_to_at_host(AtHostOp::LockServer { state, f_lock }) {
        Ok(AtHostReply::Status(hr)) => hr,
        Ok(AtHostReply::Marshal(Err(hr))) => hr,
        Ok(AtHostReply::Marshal(Ok(m))) => {
            drop(m);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `HRESULT WINAPI InternalDoATClassCreate(PFNGETCLASSOBJECT pfnGetClassObject, REFCLSID rclsid, REFIID riid, void **ppv)`
///
/// Verified across retail `combase.dll` `10.0.10240.16384` (ord `399`, RVA `0x152db0`),
/// `10.0.22621.317` (ord `489`, RVA `0x1026b0`, matching `combase.pdb`), and
/// `10.0.26100.863` (ord `490`, RVA `0x1921c0`), plus live caller `ole32.dll` `0x259a7`.
pub unsafe extern "win64" fn InternalDoATClassCreate(
    pfn_get_class_object: *const c_void,
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_span) = capture_out_ptr(ppv) else {
        return E_POINTER;
    };
    let clsid = match read_guid_arg(rclsid) {
        Ok(g) => g,
        Err(hr) => {
            let _ = out_span.publish(None, || ppv.write_unaligned(null_mut()));
            return hr;
        }
    };
    let iid = match read_guid_arg(riid) {
        Ok(g) => g,
        Err(hr) => {
            let _ = out_span.publish(None, || ppv.write_unaligned(null_mut()));
            return hr;
        }
    };
    if !out_span.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    if pfn_get_class_object.is_null() {
        return E_INVALIDARG;
    }
    let Ok(pfn) = ValidatedCallback::capture(pfn_get_class_object as usize) else {
        return E_INVALIDARG;
    };
    // Retail CDllHost::GetClassObject calls GetHostProxy() -> InitChannelIfNecessary();
    // on an uninitialized thread GetHostProxy() returns NULL and GetClassObject
    // returns CO_E_DLLNOTFOUND (0x800401f8, 22621 RVA 0x1af992).
    if ole32::thread_state_closing() || current_apartment_id().is_none() {
        return CO_E_DLLNOTFOUND;
    }

    match dispatch_to_at_host(AtHostOp::GetClassObject { pfn, clsid, iid }) {
        Ok(AtHostReply::Marshal(Ok(m))) => materialize_at_result(m, &iid, ppv, &out_span),
        Ok(AtHostReply::Marshal(Err(hr))) => hr,
        Ok(AtHostReply::Status(hr)) => hr,
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// Focused native regressions (must stay at bottom for win32-rt/build.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod retire506;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, register_vtable_once};
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE,
        MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE,
    };
    use crate::kernel32::threads::WaitForSingleObject;
    use crate::misc::combase::{
        CoCreateFreeThreadedMarshaler, CoGetApartmentType, CoRegisterMessageFilter, CoUninitialize,
    };
    use crate::user32::message::PostThreadMessageW;
    use std::sync::atomic::{AtomicI32, AtomicUsize};
    use std::sync::{Barrier, OnceLock};

    const COINIT_MULTITHREADED: u32 = 0x0;
    const HEAP_ZERO_MEMORY: u32 = 0x8;
    const WM_DDE_FIRST: u32 = 0x03e0;
    const RPC_E_CALL_CANCELED: HRESULT = 0x8001_0002u32 as i32;

    pub(super) const CLSID_REG_HOST_CF: Guid = guid("485a0001-1111-2222-3333-444455556666");
    pub(super) const CLSID_REG_FTM_CF: Guid = guid("485a0002-1111-2222-3333-444455556666");
    const CLSID_REG_TAMPER_IMARSHAL: Guid = guid("485a0003-1111-2222-3333-444455556666");

    pub(super) static LIVE_HOST_OBJS: AtomicI32 = AtomicI32::new(0);
    static LAST_HOST_TID: AtomicU32 = AtomicU32::new(0);
    static LAST_HOST_APT: AtomicI32 = AtomicI32::new(-1);
    pub(super) static LAST_RELEASE_TID: AtomicU32 = AtomicU32::new(0);
    static TAMPERED_CALLS: AtomicU32 = AtomicU32::new(0);
    static LAST_TAMPER_MARSHAL: AtomicUsize = AtomicUsize::new(0);

    // Gate hooks for deterministic synchronization in tests.
    static LOCK_ENTERED_EVENT: AtomicUsize = AtomicUsize::new(0);
    static LOCK_RELEASE_EVENT: AtomicUsize = AtomicUsize::new(0);
    static LOCK_SAW_LIVE: AtomicI32 = AtomicI32::new(0);
    static DESTROYED_EVENT: AtomicUsize = AtomicUsize::new(0);

    #[repr(C)]
    struct RegHostFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        ftm: AtomicUsize,
        tamper_marshal: bool,
    }

    unsafe extern "win64" fn reg_cf_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let cf = &*(this as *const RegHostFactory);
        if *riid == IID_IUnknown || *riid == IID_IClassFactory {
            cf.refs.fetch_add(1, Ordering::SeqCst);
            *ppv = this;
            return S_OK;
        }
        if *riid == IID_IMarshal {
            if cf.tamper_marshal {
                let m = HeapAlloc(
                    GetProcessHeap(),
                    HEAP_ZERO_MEMORY,
                    size_of::<TamperMarshalObj>(),
                )
                .cast::<TamperMarshalObj>();
                if !m.is_null() {
                    (*m).vtbl = tamper_marshal_vtbl();
                    LAST_TAMPER_MARSHAL.store(m as usize, Ordering::Release);
                    *ppv = m.cast();
                    return S_OK;
                }
            }
            let ftm = cf.ftm.load(Ordering::Acquire) as *mut c_void;
            if !ftm.is_null() {
                return com_call_qi(ftm, riid, ppv);
            }
        }
        *ppv = null_mut();
        E_NOINTERFACE
    }

    unsafe extern "win64" fn reg_cf_add_ref(this: *mut c_void) -> u32 {
        let cf = &*(this as *const RegHostFactory);
        cf.refs.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "win64" fn reg_cf_release(this: *mut c_void) -> u32 {
        let cf = &*(this as *const RegHostFactory);
        let prev = cf.refs.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            LAST_RELEASE_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
            let ftm = cf.ftm.swap(0, Ordering::AcqRel) as *mut c_void;
            if !ftm.is_null() {
                com_call_release(ftm);
            }
            LIVE_HOST_OBJS.fetch_sub(1, Ordering::SeqCst);
            let ev = DESTROYED_EVENT.load(Ordering::Acquire) as HANDLE;
            if !ev.is_null() {
                SetEvent(ev);
            }
            let _ = HeapFree(GetProcessHeap(), 0, this);
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn reg_cf_create_instance(
        _this: *mut c_void,
        punk_outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !punk_outer.is_null() {
            *ppv = null_mut();
            return CLASS_E_NOAGGREGATION;
        }
        if *riid != IID_IUnknown && *riid != IID_IClassFactory {
            *ppv = null_mut();
            return E_NOINTERFACE;
        }
        let obj = alloc_reg_host_factory(false, false);
        if obj.is_null() {
            *ppv = null_mut();
            return E_OUTOFMEMORY;
        }
        *ppv = obj.cast();
        S_OK
    }

    unsafe extern "win64" fn reg_cf_lock_server(this: *mut c_void, _f_lock: BOOL) -> HRESULT {
        let cf = &*(this as *const RegHostFactory);
        let entered = LOCK_ENTERED_EVENT.load(Ordering::Acquire) as HANDLE;
        let gate = LOCK_RELEASE_EVENT.load(Ordering::Acquire) as HANDLE;
        if !entered.is_null() {
            SetEvent(entered);
        }
        if !gate.is_null() {
            let _ = WaitForSingleObject(gate, 5000);
        }
        // Must still be alive while LockServer executes even if caller released concurrently.
        LOCK_SAW_LIVE.store(cf.refs.load(Ordering::SeqCst) as i32, Ordering::SeqCst);
        S_OK
    }

    fn reg_cf_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                reg_cf_qi as *const () as usize,
                reg_cf_add_ref as *const () as usize,
                reg_cf_release as *const () as usize,
                reg_cf_create_instance as *const () as usize,
                reg_cf_lock_server as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn tampered_slot_fn(_this: *mut c_void) -> HRESULT {
        TAMPERED_CALLS.fetch_add(1, Ordering::SeqCst);
        E_FAIL
    }

    fn tampered_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                tampered_slot_fn as *const () as usize,
                tampered_slot_fn as *const () as usize,
                tampered_slot_fn as *const () as usize,
                tampered_slot_fn as *const () as usize,
                tampered_slot_fn as *const () as usize,
            ]
        })
    }

    #[repr(C)]
    struct TamperMarshalObj {
        vtbl: *const usize,
    }

    unsafe extern "win64" fn tamper_m_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        *ppv = null_mut();
        E_NOINTERFACE
    }
    unsafe extern "win64" fn tamper_m_add_ref(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn tamper_m_release(this: *mut c_void) -> u32 {
        let _ = HeapFree(GetProcessHeap(), 0, this);
        0
    }
    unsafe extern "win64" fn tamper_m_get_unmarshal_class(
        this: *mut c_void,
        _riid: *const Guid,
        _pv: *mut c_void,
        _ctx: u32,
        _pv_ctx: *mut c_void,
        _flags: u32,
        p_clsid: *mut Guid,
    ) -> HRESULT {
        // Tamper our own vtable pointer during the guest callback!
        // A raw ComPtr::drop would blindly jump into tampered_vtbl()[2].
        let obj = this.cast::<TamperMarshalObj>();
        (*obj).vtbl = tampered_vtbl();
        *p_clsid = Guid::ZERO;
        E_FAIL
    }

    fn tamper_marshal_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                tamper_m_qi as *const () as usize,
                tamper_m_add_ref as *const () as usize,
                tamper_m_release as *const () as usize,
                tamper_m_get_unmarshal_class as *const () as usize,
            ]
        })
    }

    unsafe fn alloc_reg_host_factory(with_ftm: bool, tamper_marshal: bool) -> *mut RegHostFactory {
        let obj = HeapAlloc(
            GetProcessHeap(),
            HEAP_ZERO_MEMORY,
            size_of::<RegHostFactory>(),
        )
        .cast::<RegHostFactory>();
        if obj.is_null() {
            return null_mut();
        }
        obj.write(RegHostFactory {
            vtbl: reg_cf_vtbl(),
            refs: AtomicU32::new(1),
            ftm: AtomicUsize::new(0),
            tamper_marshal,
        });
        LIVE_HOST_OBJS.fetch_add(1, Ordering::SeqCst);
        if with_ftm {
            let mut ftm: *mut c_void = null_mut();
            if CoCreateFreeThreadedMarshaler(obj.cast(), &mut ftm) == S_OK {
                (*obj).ftm.store(ftm as usize, Ordering::Release);
            }
        }
        obj
    }

    pub(super) unsafe extern "win64" fn reg_dll_get_class_object(
        rclsid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        LAST_HOST_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
        let mut apt = -1i32;
        let mut qual = -1i32;
        if CoGetApartmentType(&mut apt, &mut qual) == S_OK {
            LAST_HOST_APT.store(apt, Ordering::SeqCst);
        }
        let (with_ftm, tamper_marshal) = if *rclsid == CLSID_REG_HOST_CF {
            (false, false)
        } else if *rclsid == CLSID_REG_FTM_CF {
            (true, false)
        } else if *rclsid == CLSID_REG_TAMPER_IMARSHAL {
            (false, true)
        } else {
            *ppv = null_mut();
            return CLASS_E_CLASSNOTAVAILABLE;
        };
        let obj = alloc_reg_host_factory(with_ftm, tamper_marshal);
        if obj.is_null() {
            *ppv = null_mut();
            return E_OUTOFMEMORY;
        }
        let hr = reg_cf_qi(obj.cast(), riid, ppv);
        reg_cf_release(obj.cast());
        hr
    }

    pub(super) fn register_fn(f: usize) -> *const c_void {
        crate::register_native_va(f as u64, f);
        f as *const c_void
    }

    #[test]
    fn concurrent_single_init_and_no_orphan_worker() {
        let before = AT_HOST_SPAWN_COUNT.load(Ordering::Acquire);
        let pfn = register_fn(reg_dll_get_class_object as *const () as usize) as usize;
        let baseline = LIVE_HOST_OBJS.load(Ordering::SeqCst);
        const THREADS: usize = 6;
        let barrier = Arc::new(Barrier::new(THREADS));
        let mut handles = Vec::with_capacity(THREADS);

        for _ in 0..THREADS {
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || unsafe {
                assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                b.wait();
                let mut cf: *mut c_void = null_mut();
                assert_eq!(
                    InternalDoATClassCreate(
                        pfn as *const c_void,
                        &CLSID_REG_HOST_CF,
                        &IID_IClassFactory,
                        &mut cf,
                    ),
                    S_OK
                );
                assert!(!cf.is_null());
                let host_tid = ready_host().unwrap().host_tid.load(Ordering::Acquire);
                assert_ne!(host_tid, 0);
                assert_ne!(host_tid, GetCurrentThreadId());
                assert_eq!(com_call_release(cf), 0);
                CoUninitialize();
                host_tid
            }));
        }

        let tids: Vec<u32> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for &tid in &tids {
            assert_eq!(tid, tids[0]);
        }
        assert_eq!(AT_HOST_SPAWN_COUNT.load(Ordering::Acquire), before + 1);
        assert!(ready_host().is_none());
        assert_eq!(LAST_HOST_TID.load(Ordering::SeqCst), tids[0]);
        // The worker is MAINSTA when no other STA predates it.
        assert!(matches!(LAST_HOST_APT.load(Ordering::SeqCst), 0 | 3));
        assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);
    }

    #[test]
    fn detached_factories_cannot_cross_host_generations() {
        unsafe {
            let pfn = register_fn(reg_dll_get_class_object as *const () as usize);
            let baseline = LIVE_HOST_OBJS.load(Ordering::SeqCst);
            let create = || {
                assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                let mut cf = null_mut();
                assert_eq!(
                    InternalDoATClassCreate(pfn, &CLSID_REG_HOST_CF, &IID_IClassFactory, &mut cf),
                    S_OK
                );
                cf
            };
            let stale = create();
            let old = ready_host().unwrap();
            CoUninitialize();
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);
            let current = create();
            assert!(!Arc::ptr_eq(&old, &ready_host().unwrap()));
            let mut out = current;
            assert_eq!(
                com_call_qi(stale, &IID_IUnknown, &mut out),
                CO_E_NOTINITIALIZED
            );
            assert!(out.is_null());
            assert_eq!(at_proxy_cf_add_ref(stale), 0);
            assert_eq!(at_proxy_cf_lock_server(stale, TRUE), CO_E_NOTINITIALIZED);
            assert_eq!(com_call_release(stale), 0);
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline + 1);
            assert_eq!(com_call_release(current), 0);
            CoUninitialize();
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);
        }
    }

    #[test]
    fn proxy_canonical_identity_qi_lifetime_and_private_table_hardening() {
        std::thread::spawn(|| unsafe {
            let pfn = register_fn(reg_dll_get_class_object as *const () as usize);
            let baseline = LIVE_HOST_OBJS.load(Ordering::SeqCst);
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);

            // 1. Start as IUnknown-only proxy (slot 0).
            let mut unk: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(pfn, &CLSID_REG_HOST_CF, &IID_IUnknown, &mut unk),
                S_OK
            );
            assert!(!unk.is_null());

            // Forged slot-1 pointer before QI(IClassFactory) must be rejected.
            let forged_cf = proxy_cf_from_base(unk);
            assert_eq!(at_proxy_cf_add_ref(forged_cf), 0);
            assert_eq!(at_proxy_cf_release(forged_cf), 0);
            assert_eq!(at_proxy_cf_lock_server(forged_cf, TRUE), E_NOINTERFACE);

            // 2. Upgrade via QI(IClassFactory) and verify canonical COM identity.
            let mut cf: *mut c_void = null_mut();
            assert_eq!(com_call_qi(unk, &IID_IClassFactory, &mut cf), S_OK);
            assert_eq!(cf, forged_cf);

            let mut unk2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(cf, &IID_IUnknown, &mut unk2), S_OK);
            assert_eq!(unk2, unk);

            let mut cf2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(unk2, &IID_IClassFactory, &mut cf2), S_OK);
            assert_eq!(cf2, cf);

            // 3. Aliasing riid and ppv in QI must snapshot riid before zeroing *ppv.
            let mut aliased = IID_IUnknown;
            let aliased_ptr = (&mut aliased as *mut Guid).cast::<*mut c_void>();
            assert_eq!(com_call_qi(cf, &aliased as *const Guid, aliased_ptr), S_OK);
            let unk3 = aliased_ptr.read_unaligned();
            assert_eq!(unk3, unk);
            assert_eq!(com_call_release(unk3), 4);

            // 4. Guest HeapFree and overlapping ppv against PrivateComTable header are rejected.
            assert_eq!(HeapFree(GetProcessHeap(), 0, unk), FALSE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, cf), FALSE);
            assert_eq!(
                com_call_qi(cf, &IID_IUnknown, unk.cast::<*mut c_void>()),
                E_POINTER
            );

            // 5. Proxy header tamper is detected and rejected cleanly.
            let saved_vtbl = unk.cast::<usize>().read_unaligned();
            unk.cast::<usize>().write_unaligned(0xdead_beefusize);
            assert_eq!(at_proxy_unk_add_ref(unk), 0);
            assert_eq!(at_proxy_cf_lock_server(cf, TRUE), E_INVALIDARG);
            unk.cast::<usize>().write_unaligned(saved_vtbl);

            // Release extra refs back down to 1 (`cf`).
            assert_eq!(com_call_release(cf2), 3);
            assert_eq!(com_call_release(unk2), 2);
            assert_eq!(com_call_release(unk), 1);

            // 6. Concurrent final Release while LockServer is in flight keeps host
            //    object pinned until LockServer finishes, then releases cleanly.
            let entered = OwnedEvent::new(true).unwrap();
            let gate = OwnedEvent::new(true).unwrap();
            LOCK_ENTERED_EVENT.store(entered.raw() as usize, Ordering::Release);
            LOCK_RELEASE_EVENT.store(gate.raw() as usize, Ordering::Release);
            LOCK_SAW_LIVE.store(0, Ordering::SeqCst);

            let cf_usize = cf as usize;
            let lock_thread = std::thread::spawn(move || {
                assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                let hr = at_proxy_cf_lock_server(cf_usize as *mut c_void, TRUE);
                CoUninitialize();
                hr
            });

            assert_eq!(WaitForSingleObject(entered.raw(), 5000), 0);
            // Release final guest ref while LockServer is parked on gATHost.
            assert_eq!(com_call_release(cf), 0);
            // Proxy is immediately removed from table; further calls fail.
            assert_eq!(at_proxy_cf_lock_server(cf, TRUE), E_INVALIDARG);
            // Host object must STILL be alive because LockServer holds Arc<AtProxyState>.
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline + 1);

            gate.set();
            assert_eq!(lock_thread.join().unwrap(), S_OK);
            assert!(LOCK_SAW_LIVE.load(Ordering::SeqCst) > 0);
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);

            LOCK_ENTERED_EVENT.store(0, Ordering::Release);
            LOCK_RELEASE_EVENT.store(0, Ordering::Release);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    // STA CoWait + IMessageFilter regression state.
    static STA_CALLER_TID: AtomicU32 = AtomicU32::new(0);
    static STA_FILTER_TID: AtomicU32 = AtomicU32::new(0);
    static STA_NESTED_HR: AtomicI32 = AtomicI32::new(E_FAIL);
    static STA_GATE_EVENT: AtomicUsize = AtomicUsize::new(0);
    static STA_FILTER_ACTION: AtomicU32 = AtomicU32::new(2); // PENDINGMSG_WAITDEFPROCESS
    static STA_NEST_ONCE: AtomicBool = AtomicBool::new(false);

    #[repr(C)]
    struct StaTestFilter {
        vtbl: *const usize,
    }

    unsafe extern "win64" fn sta_flt_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if *riid == IID_IUnknown {
            *ppv = this;
            S_OK
        } else {
            *ppv = null_mut();
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn sta_flt_ref(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn sta_flt_incoming(
        _this: *mut c_void,
        _cat: u32,
        _htask: HANDLE,
        _tick: u32,
        _info: *mut c_void,
    ) -> u32 {
        0
    }
    unsafe extern "win64" fn sta_flt_retry(
        _this: *mut c_void,
        _htask: HANDLE,
        _tick: u32,
        _reject: u32,
    ) -> u32 {
        u32::MAX
    }
    unsafe extern "win64" fn sta_flt_pending(
        _this: *mut c_void,
        _htask: HANDLE,
        _tick: u32,
        _pending: u32,
    ) -> u32 {
        STA_FILTER_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
        let action = STA_FILTER_ACTION.load(Ordering::Acquire);
        if action != 0 {
            let gate = STA_GATE_EVENT.load(Ordering::Acquire) as HANDLE;
            if !gate.is_null() {
                SetEvent(gate);
            }
            if STA_NEST_ONCE.swap(false, Ordering::AcqRel) {
                let pfn = register_fn(reg_dll_get_class_object as *const () as usize);
                let mut nested_cf: *mut c_void = null_mut();
                let hr = InternalDoATClassCreate(
                    pfn,
                    &CLSID_REG_HOST_CF,
                    &IID_IClassFactory,
                    &mut nested_cf,
                );
                STA_NESTED_HR.store(hr, Ordering::SeqCst);
                if !nested_cf.is_null() {
                    com_call_release(nested_cf);
                }
            }
        }
        action
    }

    fn sta_flt_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                sta_flt_qi as *const () as usize,
                sta_flt_ref as *const () as usize,
                sta_flt_ref as *const () as usize,
                sta_flt_incoming as *const () as usize,
                sta_flt_retry as *const () as usize,
                sta_flt_pending as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn sta_cowait_get_class_object(
        rclsid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let caller_tid = STA_CALLER_TID.load(Ordering::Acquire);
        if caller_tid == 0 || PostThreadMessageW(caller_tid, WM_DDE_FIRST, 0, 0) == FALSE {
            return E_FAIL;
        }
        let gate = STA_GATE_EVENT.load(Ordering::Acquire) as HANDLE;
        if !gate.is_null() {
            if WaitForSingleObject(gate, 5000) != 0 {
                return E_FAIL;
            }
        }
        reg_dll_get_class_object(rclsid, riid, ppv)
    }

    #[test]
    fn sta_caller_cowait_pumps_callbacks_and_cancel_releases_without_leak() {
        std::thread::spawn(|| unsafe {
            let pfn = register_fn(sta_cowait_get_class_object as *const () as usize);
            let baseline = LIVE_HOST_OBJS.load(Ordering::SeqCst);
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let sta_tid = GetCurrentThreadId();
            // The worker can post before the first MsgWait creates a queue.
            let _queue = crate::user32::message::current_queue();

            let mut filter = StaTestFilter {
                vtbl: sta_flt_vtbl(),
            };
            assert_eq!(
                CoRegisterMessageFilter((&mut filter as *mut StaTestFilter).cast(), null_mut()),
                S_OK
            );

            // Part A: CoWaitForMultipleHandles pumps IMessageFilter::MessagePending on
            // the caller STA thread and supports lock-free reentrant InternalDoATClassCreate.
            let gate_a = OwnedEvent::new(true).unwrap();
            STA_CALLER_TID.store(sta_tid, Ordering::Release);
            STA_FILTER_TID.store(0, Ordering::SeqCst);
            STA_NESTED_HR.store(E_FAIL, Ordering::SeqCst);
            STA_GATE_EVENT.store(gate_a.raw() as usize, Ordering::Release);
            STA_FILTER_ACTION.store(2, Ordering::Release);
            STA_NEST_ONCE.store(true, Ordering::Release);

            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(pfn, &CLSID_REG_HOST_CF, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());
            assert_eq!(STA_FILTER_TID.load(Ordering::SeqCst), sta_tid);
            assert_eq!(STA_NESTED_HR.load(Ordering::SeqCst), S_OK);
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);

            // Part B: IMessageFilter canceling CoWait returns RPC_E_CALL_CANCELED, and
            // when gATHost finishes later it cleans up the abandoned result with zero leaks.
            let gate_b = OwnedEvent::new(true).unwrap();
            let destroyed = OwnedEvent::new(true).unwrap();
            STA_GATE_EVENT.store(gate_b.raw() as usize, Ordering::Release);
            STA_FILTER_ACTION.store(0, Ordering::Release); // PENDINGMSG_CANCELCALL
            DESTROYED_EVENT.store(destroyed.raw() as usize, Ordering::Release);

            let mut canceled_out = 1usize as *mut c_void;
            assert_eq!(
                InternalDoATClassCreate(
                    pfn,
                    &CLSID_REG_HOST_CF,
                    &IID_IClassFactory,
                    &mut canceled_out,
                ),
                RPC_E_CALL_CANCELED
            );
            assert!(canceled_out.is_null());

            // Unblock gATHost so it finishes creating the factory and immediately cleans it up.
            gate_b.set();
            assert_eq!(WaitForSingleObject(destroyed.raw(), 5000), 0);
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);
            let host_tid = ready_host().unwrap().host_tid.load(Ordering::Acquire);
            assert_eq!(LAST_RELEASE_TID.load(Ordering::SeqCst), host_tid);

            // Drain any leftover DDE test message on this STA thread.
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != FALSE {}

            DESTROYED_EVENT.store(0, Ordering::Release);
            STA_GATE_EVENT.store(0, Ordering::Release);
            STA_CALLER_TID.store(0, Ordering::Release);
            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    static RECURSE_COUNT: AtomicU32 = AtomicU32::new(0);
    static RECURSE_LIMIT_HR: AtomicI32 = AtomicI32::new(S_OK);

    unsafe extern "win64" fn recursive_get_class_object(
        rclsid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        RECURSE_COUNT.fetch_add(1, Ordering::SeqCst);
        let mut result = [0xa5u8; 6];
        let out = result.as_mut_ptr().add(1).cast::<BOOL>();
        if InternalCallerIsAppContainer(out) != S_OK
            || result != [0xa5, 0, 0, 0, 0, 0xa5]
            || InternalCallerIsAppContainer(null_mut()) != E_POINTER
        {
            return E_FAIL;
        }
        let pfn = register_fn(recursive_get_class_object as *const () as usize);
        let mut nested: *mut c_void = null_mut();
        let hr = InternalDoATClassCreate(pfn, rclsid, riid, &mut nested);
        if InternalCallerIsAppContainer(out) != S_OK {
            return E_FAIL;
        }
        if hr == E_UNEXPECTED {
            RECURSE_LIMIT_HR.store(hr, Ordering::SeqCst);
        }
        *ppv = null_mut();
        hr
    }

    #[test]
    fn bounded_recursion_and_bounded_queue() {
        // 1. Recursion on gATHost is strictly bounded by MAX_AT_HOST_DEPTH.
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            let pfn = register_fn(recursive_get_class_object as *const () as usize);
            RECURSE_COUNT.store(0, Ordering::SeqCst);
            RECURSE_LIMIT_HR.store(S_OK, Ordering::SeqCst);
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(pfn, &CLSID_REG_HOST_CF, &IID_IClassFactory, &mut out),
                E_UNEXPECTED
            );
            assert!(out.is_null());
            assert_eq!(RECURSE_LIMIT_HR.load(Ordering::SeqCst), E_UNEXPECTED);
            assert_eq!(RECURSE_COUNT.load(Ordering::SeqCst), MAX_AT_HOST_DEPTH);
            let mut sentinel = 99;
            assert_eq!(
                InternalCallerIsAppContainer(&mut sentinel),
                0x8001_0117u32 as i32
            );
            assert_eq!(sentinel, 99);
            CoUninitialize();
        })
        .join()
        .unwrap();

        // 2. Normal request queue is strictly bounded by MAX_PENDING_AT_REQUESTS.
        let mut queues = AtHostQueues::default();
        let ev = Arc::new(OwnedEvent::new(true).unwrap());
        for _ in 0..MAX_PENDING_AT_REQUESTS {
            let reply = Arc::new(AtReply {
                state: Mutex::new(AtReplyState {
                    result: None,
                    abandoned: false,
                }),
                done_event: Arc::clone(&ev),
            });
            let req = AtHostRequest {
                op: AtHostOp::GetClassObject {
                    pfn: ValidatedCallback::ZERO,
                    clsid: Guid::ZERO,
                    iid: IID_IUnknown,
                },
                reply,
            };
            assert!(queues.push_normal(req).is_ok());
        }
        let overflow_reply = Arc::new(AtReply {
            state: Mutex::new(AtReplyState {
                result: None,
                abandoned: false,
            }),
            done_event: Arc::clone(&ev),
        });
        let overflow_req = AtHostRequest {
            op: AtHostOp::GetClassObject {
                pfn: ValidatedCallback::ZERO,
                clsid: Guid::ZERO,
                iid: IID_IUnknown,
            },
            reply: overflow_reply,
        };
        assert!(queues.push_normal(overflow_req).is_err());
        assert_eq!(queues.normal.len(), MAX_PENDING_AT_REQUESTS);
    }

    static REVOKE_PPV_ADDR: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn revoking_get_class_object(
        rclsid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let addr = REVOKE_PPV_ADDR.swap(0, Ordering::AcqRel);
        if addr != 0 {
            let _ = HeapFree(GetProcessHeap(), 0, addr as *mut c_void);
        }
        reg_dll_get_class_object(rclsid, riid, ppv)
    }

    #[test]
    fn revoked_output_tamper_and_stale_callback_validation() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            let baseline = LIVE_HOST_OBJS.load(Ordering::SeqCst);

            // 1. Revoking guest ppv (HeapFree) during DllGetClassObject is caught by
            //    OutputSpan for both Hosted and FTM Stream paths with zero leaks.
            let rev_pfn = register_fn(revoking_get_class_object as *const () as usize);
            for clsid in [CLSID_REG_HOST_CF, CLSID_REG_FTM_CF] {
                let ppv_mem =
                    HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size_of::<*mut c_void>())
                        .cast::<*mut c_void>();
                assert!(!ppv_mem.is_null());
                REVOKE_PPV_ADDR.store(ppv_mem as usize, Ordering::Release);
                assert_eq!(
                    InternalDoATClassCreate(rev_pfn, &clsid, &IID_IClassFactory, ppv_mem),
                    E_POINTER
                );
                assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);
            }

            // 2. Host object whose IMarshal::GetUnmarshalClass tampers its own vtable
            //    does NOT jump into tampered Release (no unvalidated ComPtr::drop).
            let pfn = register_fn(reg_dll_get_class_object as *const () as usize);
            TAMPERED_CALLS.store(0, Ordering::SeqCst);
            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(
                    pfn,
                    &CLSID_REG_TAMPER_IMARSHAL,
                    &IID_IClassFactory,
                    &mut cf,
                ),
                S_OK
            );
            assert!(!cf.is_null());
            assert_eq!(TAMPERED_CALLS.load(Ordering::SeqCst), 0);
            let leaked_m = LAST_TAMPER_MARSHAL.swap(0, Ordering::AcqRel) as *mut c_void;
            if !leaked_m.is_null() {
                assert_eq!(HeapFree(GetProcessHeap(), 0, leaked_m), TRUE);
            }
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);

            // 3. Stale callback targets and callback generation mismatches are rejected.
            assert!(ValidatedCallback::capture(0).is_err());
            let rw = VirtualAlloc(null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!rw.is_null());
            assert!(ValidatedCallback::capture(rw as usize).is_err());
            assert_ne!(VirtualFree(rw, 0, MEM_RELEASE), 0);

            // Verify callback_generation advances across VirtualFree + same-address VirtualAlloc.
            let rx1 = VirtualAlloc(
                null_mut(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READ,
            );
            assert!(!rx1.is_null());
            let gen1 = callback_generation(rx1 as usize);
            assert!(gen1.is_some());
            let stale_cb = ValidatedCallback {
                addr: rx1 as usize,
                generation: gen1,
                guest_target: true,
            };
            assert_ne!(VirtualFree(rx1, 0, MEM_RELEASE), 0);
            assert!(stale_cb.verify_live().is_err());

            let rx2 = VirtualAlloc(rx1, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ);
            if !rx2.is_null() {
                if rx2 == rx1 {
                    assert_ne!(callback_generation(rx2 as usize), gen1);
                    assert!(stale_cb.verify_live().is_err());
                }
                assert_ne!(VirtualFree(rx2, 0, MEM_RELEASE), 0);
            }

            // 4. Verify host-object vtable tampering is rejected by WatchedMethods before call.
            let host_obj = alloc_reg_host_factory(false, false);
            assert!(!host_obj.is_null());
            let watched = HostIface::capture(host_obj.cast(), true).unwrap();
            assert!(watched
                .cf
                .as_ref()
                .unwrap()
                .target(ICLASS_FACTORY_LOCK_SERVER_SLOT)
                .is_ok());
            (*host_obj).vtbl = tampered_vtbl();
            assert!(watched
                .cf
                .as_ref()
                .unwrap()
                .target(ICLASS_FACTORY_LOCK_SERVER_SLOT)
                .is_err());
            assert!(watched.unk.target(2).is_err());
            (*host_obj).vtbl = reg_cf_vtbl();
            watched.release_on_host();
            assert_eq!(LIVE_HOST_OBJS.load(Ordering::SeqCst), baseline);

            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
