//! In-process standard OLE links. Interface layouts follow Wine 12.0-rc2
//! include/{objidl,oleidl}.idl, dlls/ole32/{ole32.spec,ole32_objidl.idl}.
//! Behavior follows Microsoft Learn's IOleLink and OleCreateLink family.
//! The persisted stream follows [MS-OLEDS] sections 2.3.3 and 2.3.3.1.
//!
//! A link owns its moniker and an aggregated presentation cache. Loading
//! storage decodes the moniker without starting a server. Binding goes
//! through IMoniker and the caller's bind context. No state lock is held
//! during a COM callback, an AddRef, or a Release.

use super::advisory::{link_formats, method, request_medium, set_data_source, writable};
use super::clipboard::{FormatEtc, Medium};
use super::data_cache::read_stream;
use super::ole_storage::{read_exact, storage_stream, write_exact};
use super::{moniker, registry, IID_IRUNNABLE_OBJECT};
use crate::com::{
    com_call_slot_raw, guid, register_vtable_once, ComPtr, Guid, IID_IPersist as IID_PERSIST,
    IID_IUnknown as IID_UNKNOWN,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::{combase::instance::Rendering, coml2};
use crate::types::{
    now_filetime, BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    HRESULT, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

type Object = *mut c_void;
type Output = *mut Object;
type This = *mut Interface;
type Result<T> = std::result::Result<T, HRESULT>;

const CLSID_LINK: Guid = guid("00000300-0000-0000-c000-000000000046");
const IID_LINK: Guid = guid("0000011d-0000-0000-c000-000000000046");
const IID_OBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");
const IID_PERSIST_STORAGE: Guid = guid("0000010a-0000-0000-c000-000000000046");
const IID_MONIKER: Guid = guid("0000000f-0000-0000-c000-000000000046");
const IID_DATA: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_CACHE: Guid = guid("0000011e-0000-0000-c000-000000000046");
const IID_CACHE2: Guid = guid("00000128-0000-0000-c000-000000000046");
const IID_VIEW: Guid = guid("0000010d-0000-0000-c000-000000000046");
const IID_VIEW2: Guid = guid("00000127-0000-0000-c000-000000000046");
const IID_CONTROL: Guid = guid("00000129-0000-0000-c000-000000000046");

const CO_E_ALREADYINITIALIZED: HRESULT = 0x8004_01f1u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const OLE_E_NOTRUNNING: HRESULT = 0x8004_0005u32 as i32;
const OLE_E_CLASSDIFF: HRESULT = 0x8004_0008u32 as i32;
const OLE_E_CANT_GETMONIKER: HRESULT = 0x8004_0009u32 as i32;
const OLE_E_CANT_BINDTOSOURCE: HRESULT = 0x8004_000au32 as i32;
const MK_E_UNAVAILABLE: HRESULT = 0x8004_01e3u32 as i32;
const MK_E_NOOBJECT: HRESULT = 0x8004_01e5u32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00fbu32 as i32;
const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;
const DV_E_TYMED: HRESULT = 0x8004_0069u32 as i32;
const OLEUPDATE_ALWAYS: u32 = 1;
const OLEUPDATE_ONCALL: u32 = 3;
const OLELINKBIND_EVENIFCLASSDIFF: u32 = 1;
const OLECREATE_LEAVERUNNING: u32 = 1;
const ADVF_PRIMEFIRST: u32 = 2;
const OLE_E_BLANK: HRESULT = 0x8004_0007u32 as i32;
const OLERENDER_DRAW: u32 = 1;
const OLERENDER_FORMAT: u32 = 2;
const OLE_STREAM: &str = "\u{1}Ole";

fn check(hr: HRESULT) -> Result<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn status(result: Result<()>) -> HRESULT {
    result.map_or_else(|hr| hr, |()| S_OK)
}

unsafe fn read<T: Copy>(p: *const T) -> Result<T> {
    if p.is_null() || inaccessible(p as usize, std::mem::size_of::<T>(), false).is_some() {
        Err(E_POINTER)
    } else {
        Ok(p.read_unaligned())
    }
}

unsafe fn clear(out: Output) -> Result<()> {
    if !writable(out) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn publish(out: Output, result: Result<ComPtr>) -> HRESULT {
    match result {
        Ok(object) => {
            out.write_unaligned(object.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn retain(ptr: Object) -> Result<ComPtr> {
    if [0, 1, 2].iter().any(|&slot| method(ptr, slot).is_none()) {
        return Err(E_POINTER);
    }
    ComPtr::retain(ptr).ok_or(E_POINTER)
}

unsafe fn acquired(hr: HRESULT, value: Object) -> Result<ComPtr> {
    check(hr)?;
    if method(value, 2).is_none() {
        return Err(E_NOINTERFACE);
    }
    ComPtr::from_raw(value).ok_or(E_NOINTERFACE)
}

unsafe fn invoke(ptr: Object, slot: usize, args: &[u64]) -> HRESULT {
    if let Err(hr) = crate::misc::combase::interface::method(ptr, slot) {
        return hr;
    }
    com_call_slot_raw(ptr, slot, args).map_or(E_NOTIMPL, |v| v as HRESULT)
}

unsafe fn context(supplied: Object) -> Result<ComPtr> {
    if !supplied.is_null() {
        return retain(supplied);
    }
    let mut p = null_mut();
    acquired(super::CreateBindCtx(0, &mut p), p)
}

unsafe fn call_object(source: &ComPtr, slot: usize, args: &[u64]) -> Result<ComPtr> {
    let mut p = null_mut();
    let mut a = [0; 7];
    if args.len() >= a.len() {
        return Err(E_INVALIDARG);
    }
    a[..args.len()].copy_from_slice(args);
    a[args.len()] = addr_of_mut!(p) as u64;
    acquired(invoke(source.as_ptr(), slot, &a[..=args.len()]), p)
}

struct ContainerLock(ComPtr);

impl ContainerLock {
    unsafe fn acquire(site: Option<Arc<ComPtr>>) -> Option<Self> {
        let container = call_object(site.as_deref()?, 5, &[]).ok()?; // IOleClientSite::GetContainer
        if invoke(container.as_ptr(), 5, &[1]) == S_OK {
            Some(Self(container))
        } else {
            None
        }
    }
}

impl Drop for ContainerLock {
    fn drop(&mut self) {
        unsafe {
            invoke(self.0.as_ptr(), 5, &[0]); // IOleContainer::LockContainer(FALSE)
        }
    }
}

struct Binding {
    identity: ComPtr,
    data: Option<ComPtr>,
    object: Option<ComPtr>,
    _container: Option<ContainerLock>,
    subscription: OnceLock<(u32, ComPtr)>,
    refreshing: AtomicBool,
}

type Listener = *mut crate::com::ComObj<SourceEvents>;

// The source owns an advise reference. Neither the source's last external
// release nor a delayed callback can keep a link or an old binding alive.
struct SourceEvents {
    link: Weak<Link>,
    binding: Weak<Binding>,
}

impl SourceEvents {
    fn current(&self) -> Option<(Arc<Link>, Arc<Binding>)> {
        let link = self.link.upgrade()?;
        let binding = self.binding.upgrade()?;
        if link.is_current(&binding) {
            Some((link, binding))
        } else {
            None
        }
    }
}

unsafe extern "win64" fn event_query(this: Listener, iid: *const Guid, out: Output) -> HRESULT {
    crate::com::qi_helper(
        this,
        iid,
        out,
        &[guid("0000010f-0000-0000-c000-000000000046")],
    )
}

unsafe extern "win64" fn source_renamed(this: Listener, mk: Object) {
    let Some((link, binding)) = (*this).inner.current() else {
        return;
    };
    let Ok(absolute) = retain(mk) else { return };
    let old = {
        let mut state = link.lock();
        if !state
            .bound
            .as_ref()
            .is_some_and(|b| Arc::ptr_eq(b, &binding))
        {
            return;
        }
        let class = state.source_class();
        state.changed();
        state.source.replace(Source {
            absolute: Arc::new(absolute),
            relative: None,
            class,
        })
    };
    drop(old);
    link.add_relative_path();
}

unsafe extern "win64" fn source_saved(this: Listener) {
    if let Some((link, _)) = (*this).inner.current() {
        if link.lock().options == OLEUPDATE_ALWAYS {
            let _ = link.refresh(null_mut());
        }
    }
}

unsafe extern "win64" fn source_closed(this: Listener) {
    let Some((link, binding)) = (*this).inner.current() else {
        return;
    };
    source_saved(this);
    if link.is_current(&binding) {
        link.disconnect();
    }
}

unsafe extern "win64" fn source_view_changed(this: Listener, _aspect: u32, _index: i32) {
    source_saved(this);
}

unsafe extern "win64" fn source_data_changed(
    this: Listener,
    _format: *const FormatEtc,
    _medium: *const Medium,
) {
    source_saved(this);
}

impl Binding {
    unsafe fn listen(self: &Arc<Self>, link: &Arc<Link>) {
        let Some(source) = &self.object else { return };
        if method(source.as_ptr(), 19).is_none() || method(source.as_ptr(), 20).is_none() {
            return;
        }
        static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                event_query as *const () as usize,
                crate::com::com_add_ref::<SourceEvents> as *const () as usize,
                crate::com::com_release::<SourceEvents> as *const () as usize,
                source_data_changed as *const () as usize,
                source_view_changed as *const () as usize,
                source_renamed as *const () as usize,
                source_saved as *const () as usize,
                source_closed as *const () as usize,
            ]
        });
        let listener = crate::com::ComObj::new(
            table,
            SourceEvents {
                link: Arc::downgrade(link),
                binding: Arc::downgrade(self),
            },
        );
        let listener = ComPtr::from_raw(listener.cast()).unwrap();
        let mut cookie = 0u32;
        if invoke(
            source.as_ptr(),
            19,
            &[listener.as_usize() as u64, addr_of_mut!(cookie) as u64],
        ) >= 0
            && cookie != 0
        {
            let _ = self.subscription.set((cookie, listener));
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        if let (Some(source), Some((cookie, _))) = (&self.object, self.subscription.get()) {
            unsafe {
                invoke(source.as_ptr(), 20, &[*cookie as u64]);
            }
        }
    }
}

#[derive(Clone)]
struct Source {
    absolute: Arc<ComPtr>,
    relative: Option<Arc<ComPtr>>,
    class: Guid,
}

#[derive(Clone, Copy, Default)]
enum StorageMode {
    #[default]
    Fresh,
    Normal,
    NoScribble {
        revision: u64,
        same: bool,
    },
    HandsOff {
        saved: Option<u64>,
    },
    // A storage or moniker callback can re-enter IPersistStorage.
    Busy,
}

#[derive(Default)]
struct State {
    storage_mode: StorageMode,
    source: Option<Source>,
    bound: Option<Arc<Binding>>,
    // Available only during the initial DAdvise registrations on paste.
    priming: Option<Arc<ComPtr>>,
    site: Option<Arc<ComPtr>>,
    monikers: [Option<Arc<ComPtr>>; 3],
    options: u32,
    times: [u64; 3],
    running_locks: u32,
    contained: bool,
    binding: bool,
    following: bool,
    follow_pending: bool,
    revision: u64,
    dirty: bool,
}

impl State {
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
    }
    fn source_class(&self) -> Guid {
        self.source.as_ref().map_or(Guid::ZERO, |s| s.class)
    }
}

#[repr(C)]
struct Interface {
    table: *const usize,
    owner: *mut Link,
}

struct Link {
    link: Interface,
    object: Interface,
    persist: Interface,
    runnable: Interface,
    data: Interface,
    cache: OnceLock<ComPtr>,
    notices: ComPtr,
    data_notices: ComPtr,
    state: Mutex<State>,
}

unsafe fn raw(this: This) -> *mut Link {
    addr_of!((*this).owner).read_unaligned()
}

// Each COM reference is one strong Arc. Temporarily pin a callback's
// receiver separately, since it may release the last external reference.
unsafe fn pin(this: This) -> Arc<Link> {
    let p = raw(this);
    Arc::increment_strong_count(p);
    Arc::from_raw(p)
}

impl Drop for Link {
    fn drop(&mut self) {
        // An outstanding EnumDAdvise may keep the holder alive longer.
        unsafe { set_data_source(&self.data_notices, None) };
    }
}

impl Link {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn cache(&self, iid: &Guid) -> Result<ComPtr> {
        self.cache.get().ok_or(E_NOINTERFACE)?.query_interface(iid)
    }

    unsafe fn cached(&self, iid: &Guid, slot: usize, args: &[u64]) -> HRESULT {
        self.cache(iid)
            .map_or_else(|hr| hr, |o| invoke(o.as_ptr(), slot, args))
    }

    // Prefer a local presentation. With custom advises a container may
    // deliberately request formats that have no local presentation cache.
    // Guard against circular link sources re-entering this fallback.
    unsafe fn data_call(&self, slot: usize, args: &[u64]) -> HRESULT {
        let hr = self.cached(&IID_DATA, slot, args);
        if hr != OLE_E_BLANK && !(slot == 5 && hr == S_FALSE) {
            return hr;
        }
        let (priming, bound) = {
            let state = self.lock();
            (state.priming.clone(), state.bound.clone())
        };
        let Some(source) = priming.as_deref().or_else(|| bound.as_ref()?.data.as_ref()) else {
            return hr;
        };
        thread_local! {
            static FORWARDING: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let identity = self as *const Link as usize;
        FORWARDING.with(|chain| {
            if chain.borrow().contains(&identity) {
                return hr;
            }
            chain.borrow_mut().push(identity);
            let result = invoke(source.as_ptr(), slot, args);
            chain.borrow_mut().pop();
            result
        })
    }

    unsafe fn notify_data(&self) {
        invoke(
            self.data_notices.as_ptr(),
            6,
            &[addr_of!(self.data) as u64, 0, 0],
        );
    }

    fn is_current(&self, binding: &Arc<Binding>) -> bool {
        self.lock()
            .bound
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, binding))
    }

    unsafe fn connected(&self) -> Result<Arc<Binding>> {
        self.lock().bound.clone().ok_or(OLE_E_NOTRUNNING)
    }

    unsafe fn forward(&self, slot: usize, args: &[u64]) -> HRESULT {
        let bound = match self.connected() {
            Ok(bound) => bound,
            Err(hr) => return hr,
        };
        let Some(source) = &bound.object else {
            return E_NOINTERFACE;
        };
        invoke(source.as_ptr(), slot, args)
    }

    // Both DAdvise and DUnadvise can synchronously change the binding.
    // Serialize transitions without holding the link lock during calls to
    // the source. A nested request supersedes the in-flight transition.
    unsafe fn follow(&self) {
        let mut state = self.lock();
        state.follow_pending = true;
        if state.following {
            return;
        }
        state.following = true;
        while state.follow_pending {
            state.follow_pending = false;
            let bound = state
                .bound
                .clone()
                .filter(|_| state.options == OLEUPDATE_ALWAYS);
            drop(state);
            self.cached(&IID_CONTROL, 4, &[]);
            let data = bound.as_ref().and_then(|b| b.data.as_ref());
            if !self.lock().follow_pending {
                set_data_source(&self.data_notices, data);
                if let Some(source) = data {
                    if !self.lock().follow_pending {
                        self.cached(&IID_CONTROL, 3, &[source.as_usize() as u64]);
                    }
                }
            }
            drop(bound);
            state = self.lock();
        }
        state.following = false;
    }

    unsafe fn disconnect(&self) {
        let old = self.lock().bound.take();
        if old.is_some() {
            self.follow();
        }
        drop(old);
    }

    unsafe fn change_source(&self, new: Option<Source>) {
        let (old, bound) = {
            let mut state = self.lock();
            state.times = [0; 3];
            state.changed();
            (
                std::mem::replace(&mut state.source, new),
                state.bound.take(),
            )
        };
        if bound.is_some() {
            self.follow();
        }
        drop(bound);
        drop(old);
        self.add_relative_path();
    }

    unsafe fn container_moniker(&self) -> Option<ComPtr> {
        let (assigned, site) = {
            let state = self.lock();
            (state.monikers[0].clone(), state.site.clone())
        };
        if let Some(mk) = assigned {
            return Some((*mk).clone());
        }
        // OLEGETMONIKER_ONLYIFTHERE and OLEWHICHMK_CONTAINER. Do not
        // implicitly rename an unsaved document to obtain this moniker.
        call_object(site.as_deref()?, 4, &[1, 1]).ok()
    }

    unsafe fn add_relative_path(&self) {
        let (absolute, revision) = {
            let state = self.lock();
            let Some(source) = &state.source else { return };
            if source.relative.is_some() {
                return;
            }
            (source.absolute.clone(), state.revision)
        };
        let Some(container) = self.container_moniker() else {
            return;
        };
        let mut result = null_mut();
        let hr = invoke(
            container.as_ptr(),
            19,
            &[absolute.as_usize() as u64, addr_of_mut!(result) as u64],
        );
        let Ok(relative) = acquired(hr, result) else {
            return;
        };
        // MK_S_HIM returns the absolute destination unchanged when the
        // monikers have no common root. It must not be appended later.
        if hr != S_OK {
            return;
        }
        let mut state = self.lock();
        if state.revision == revision {
            if let Some(source) = &mut state.source {
                source.relative = Some(Arc::new(relative));
                state.changed();
            }
        }
    }

    unsafe fn candidates(&self) -> Result<(Option<ComPtr>, Arc<ComPtr>)> {
        let source = self.lock().source.clone().ok_or(MK_E_UNAVAILABLE)?;
        let composed = source.relative.and_then(|relative| {
            let container = self.container_moniker()?;
            call_object(&container, 11, &[relative.as_usize() as u64, 0]).ok()
        });
        Ok((composed, source.absolute))
    }

    unsafe fn absolute(&self) -> Result<ComPtr> {
        let (composed, absolute) = self.candidates()?;
        Ok(composed.unwrap_or_else(|| (*absolute).clone()))
    }

    unsafe fn bind(self: &Arc<Self>, flags: u32, supplied: Object) -> Result<Arc<Binding>> {
        self.try_bind(flags, supplied, false)
    }

    unsafe fn try_bind(
        self: &Arc<Self>,
        flags: u32,
        supplied: Object,
        running_only: bool,
    ) -> Result<Arc<Binding>> {
        if flags & !OLELINKBIND_EVENIFCLASSDIFF != 0 {
            return Err(E_INVALIDARG);
        }
        let (revision, class) = {
            let mut state = self.lock();
            if let Some(bound) = &state.bound {
                return Ok(bound.clone());
            }
            if state.binding || state.source.is_none() {
                return Err(E_FAIL);
            }
            state.binding = true;
            (state.revision, state.source_class())
        };
        let result = self.bind_source(flags, supplied, revision, class, running_only);
        self.lock().binding = false;
        result
    }

    unsafe fn bind_source(
        self: &Arc<Self>,
        flags: u32,
        supplied: Object,
        revision: u64,
        class: Guid,
        running_only: bool,
    ) -> Result<Arc<Binding>> {
        let (relative, absolute) = self.candidates()?;
        let ctx = context(supplied)?;
        let resolve = |mk: &ComPtr| -> Result<ComPtr> {
            if running_only {
                let hr = invoke(mk.as_ptr(), 15, &[ctx.as_usize() as u64, 0, 0]);
                if hr != S_OK {
                    return Err(hr);
                }
            }
            call_object(
                mk,
                8,
                &[ctx.as_usize() as u64, 0, &IID_UNKNOWN as *const Guid as u64],
            )
        };
        // Check the newly composed path first. The retaining container may
        // have moved while the source was left in its original location.
        let (identity, used_relative) = match relative.as_ref().map(resolve) {
            Some(Ok(object)) => (object, true),
            _ => (resolve(&absolute)?, false),
        };
        if identity.as_ptr() == addr_of!(self.link) as Object
            || method(identity.as_ptr(), 0).is_none()
        {
            return Err(MK_E_NOOBJECT);
        }
        let query = |iid: &Guid| {
            let mut p = null_mut();
            acquired(crate::com::com_call_qi(identity.as_ptr(), iid, &mut p), p)
        };
        let object = query(&IID_OBJECT).ok();
        let data = query(&IID_DATA).ok();
        let mut found = Guid::ZERO;
        let mut got_class = false;
        if let Ok(persist) = query(&IID_PERSIST) {
            got_class = invoke(persist.as_ptr(), 3, &[addr_of_mut!(found) as u64]) == S_OK;
        }
        if !got_class {
            if let Some(ole) = &object {
                got_class = invoke(ole.as_ptr(), 15, &[addr_of_mut!(found) as u64]) == S_OK;
            }
        }
        if got_class && found != Guid::ZERO && class != Guid::ZERO && found != class && flags == 0 {
            return Err(OLE_E_CLASSDIFF);
        }
        let relocated = relative
            .filter(|candidate| {
                invoke(candidate.as_ptr(), 13, &[absolute.as_usize() as u64]) != S_OK
            })
            .map(Arc::new);
        let site = self.lock().site.clone();
        let bound = Arc::new(Binding {
            identity,
            data,
            object,
            _container: ContainerLock::acquire(site),
            subscription: OnceLock::new(),
            refreshing: AtomicBool::new(false),
        });
        let (always, replaced) = {
            let mut state = self.lock();
            if state.revision != revision || state.source.is_none() {
                return Err(E_FAIL);
            }
            if got_class && found != Guid::ZERO && class != found {
                state.source.as_mut().unwrap().class = found;
                state.changed();
            }
            // The composed moniker succeeded at a new location, or we
            // fell back to the old absolute path. Refresh the other half.
            let replaced = if let Some(candidate) = &relocated {
                state.changed();
                let source = state.source.as_mut().unwrap();
                if used_relative {
                    Some(std::mem::replace(&mut source.absolute, candidate.clone()))
                } else {
                    source.relative.take()
                }
            } else {
                None
            };
            state.bound = Some(bound.clone());
            (state.options == OLEUPDATE_ALWAYS, replaced)
        };
        if replaced.is_some() && !used_relative {
            self.add_relative_path();
        }
        drop(replaced);
        bound.listen(self);
        if !self.is_current(&bound) {
            return Err(OLE_E_NOTRUNNING);
        }
        if always && bound.data.is_some() {
            self.follow();
            if !self.is_current(&bound) {
                return Err(OLE_E_NOTRUNNING);
            }
        }
        Ok(bound)
    }

    unsafe fn refresh(self: &Arc<Self>, context: Object) -> Result<()> {
        let bound = self.bind(0, context).map_err(|_| OLE_E_CANT_BINDTOSOURCE)?;
        if bound.refreshing.swap(true, Ordering::AcqRel) {
            return Err(super::E_UNEXPECTED);
        }
        let result = self.refresh_bound(&bound, context);
        bound.refreshing.store(false, Ordering::Release);
        result
    }

    unsafe fn refresh_bound(&self, bound: &Arc<Binding>, context: Object) -> Result<()> {
        if !context.is_null() {
            check(invoke(context, 3, &[bound.identity.as_usize() as u64]))?;
        }
        let data = bound.data.as_ref().ok_or(E_NOINTERFACE)?;
        check(self.cached(&IID_CACHE2, 8, &[data.as_usize() as u64, 0x7fff_fffe, 0]))?;
        let stamp = self.last_change().unwrap_or(0);
        let mut state = self.lock();
        if !state
            .bound
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, bound))
        {
            return Err(OLE_E_NOTRUNNING);
        }
        let now = now_filetime();
        state.times = [now, now, stamp];
        state.changed();
        drop(state);
        self.notify_data();
        Ok(())
    }

    unsafe fn last_change(&self) -> Result<u64> {
        let source = self.absolute()?;
        let ctx = context(null_mut())?;
        let mut time = 0u64;
        let hr = invoke(
            source.as_ptr(),
            16,
            &[ctx.as_usize() as u64, 0, addr_of_mut!(time) as u64],
        );
        if hr == S_OK {
            Ok(time)
        } else {
            Err(hr)
        }
    }
}

unsafe extern "win64" fn add_ref(this: This) -> u32 {
    let owner = pin(this);
    let count = Arc::strong_count(&owner);
    let _ = Arc::into_raw(owner);
    count as u32
}

unsafe extern "win64" fn release(this: This) -> u32 {
    let owner = Arc::from_raw(raw(this));
    let count = Arc::strong_count(&owner) - 1;
    drop(owner);
    count as u32
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let Ok(iid) = read(iid) else {
        return E_POINTER;
    };
    let link = raw(this);
    let iface = match iid {
        IID_UNKNOWN | IID_LINK => addr_of_mut!((*link).link),
        IID_OBJECT => addr_of_mut!((*link).object),
        IID_PERSIST | IID_PERSIST_STORAGE => addr_of_mut!((*link).persist),
        IID_IRUNNABLE_OBJECT => addr_of_mut!((*link).runnable),
        IID_DATA => addr_of_mut!((*link).data),
        IID_CACHE | IID_CACHE2 | IID_VIEW | IID_VIEW2 => {
            return publish(out, (*link).cache(&iid));
        }
        _ => return E_NOINTERFACE,
    };
    add_ref(iface);
    out.write_unaligned(iface.cast());
    S_OK
}

// IOleLink
unsafe extern "win64" fn set_options(this: This, options: u32) -> HRESULT {
    if !matches!(options, OLEUPDATE_ALWAYS | OLEUPDATE_ONCALL) {
        return E_INVALIDARG;
    }
    let link = pin(this);
    let bound = {
        let mut state = link.lock();
        if state.options == options {
            return S_OK;
        }
        state.options = options;
        state.changed();
        state.bound.is_some()
    };
    if bound {
        link.follow();
    }
    if options == OLEUPDATE_ALWAYS && bind_if_running(this) == S_OK {
        // Initiating an automatic update is independent of storing the
        // option. A source may have no current presentation available.
        let _ = link.refresh(null_mut());
    }
    S_OK
}

unsafe extern "win64" fn get_options(this: This, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned((*raw(this)).lock().options);
    S_OK
}

unsafe extern "win64" fn set_source(this: This, moniker: Object, clsid: *const Guid) -> HRESULT {
    let link = pin(this);
    if moniker.is_null() {
        link.change_source(None);
        return S_OK;
    }
    let Ok(class) = read(clsid) else {
        return E_POINTER;
    };
    let mk = match retain(moniker) {
        Ok(mk) => mk,
        Err(hr) => return hr,
    };
    link.change_source(Some(Source {
        absolute: Arc::new(mk),
        relative: None,
        class,
    }));
    S_OK
}

unsafe extern "win64" fn get_source(this: This, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    publish(out, pin(this).absolute())
}

unsafe extern "win64" fn set_name(this: This, name: *const u16) -> HRESULT {
    let link = pin(this);
    let result = (|| {
        let name = registry::checked_filename(name)?;
        let ctx = context(null_mut())?;
        let mut eaten = 0u32;
        let mut mk = null_mut();
        let hr = super::MkParseDisplayName(ctx.as_ptr(), name.as_ptr(), &mut eaten, &mut mk);
        let mk = acquired(hr, mk)?;
        if eaten as usize + 1 != name.len() {
            return Err(0x8004_01e4u32 as HRESULT); // MK_E_SYNTAX
        }
        link.change_source(Some(Source {
            absolute: Arc::new(mk),
            relative: None,
            class: Guid::ZERO,
        }));
        Ok(())
    })();
    status(result)
}

unsafe extern "win64" fn get_name(this: This, out: *mut *mut u16) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let link = pin(this);
    let result = (|| {
        let mk = link.absolute()?;
        let ctx = context(null_mut())?;
        let mut name = null_mut::<u16>();
        let hr = invoke(
            mk.as_ptr(),
            20,
            &[ctx.as_usize() as u64, 0, addr_of_mut!(name) as u64],
        );
        check(hr)?;
        if name.is_null() {
            return Err(E_FAIL);
        }
        out.write_unaligned(name);
        Ok(())
    })();
    status(result)
}

unsafe extern "win64" fn bind(this: This, flags: u32, ctx: Object) -> HRESULT {
    status(pin(this).bind(flags, ctx).map(|_| ()))
}

unsafe extern "win64" fn bind_if_running(this: This) -> HRESULT {
    status(pin(this).try_bind(0, null_mut(), true).map(|_| ()))
}

unsafe extern "win64" fn get_bound(this: This, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let link = pin(this);
    let Ok(bound) = link.connected() else {
        return E_FAIL;
    };
    out.write_unaligned(bound.identity.clone().into_raw());
    S_OK
}

unsafe extern "win64" fn unbind(this: This) -> HRESULT {
    pin(this).disconnect();
    S_OK
}

unsafe extern "win64" fn update_link(this: This, ctx: Object) -> HRESULT {
    let link = pin(this);
    let temporary = {
        let state = link.lock();
        state.contained && state.running_locks == 0 && state.bound.is_none()
    };
    let hr = status(link.refresh(ctx));
    if temporary {
        link.disconnect();
    }
    hr
}

// IRunnableObject
unsafe extern "win64" fn source_class(this: This, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let class = (*raw(this)).lock().source_class();
    out.write_unaligned(class);
    if class == Guid::ZERO {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn run(this: This, ctx: Object) -> HRESULT {
    bind(this, 0, ctx)
}

unsafe extern "win64" fn is_running(this: This) -> BOOL {
    (*raw(this)).lock().bound.is_some() as BOOL
}

unsafe extern "win64" fn lock_running(this: This, lock: BOOL, close: BOOL) -> HRESULT {
    let link = pin(this);
    let mut state = link.lock();
    if lock != 0 {
        let Some(count) = state.running_locks.checked_add(1) else {
            return E_FAIL;
        };
        state.running_locks = count;
        drop(state);
        add_ref(this);
    } else {
        let Some(count) = state.running_locks.checked_sub(1) else {
            return super::E_UNEXPECTED;
        };
        state.running_locks = count;
        drop(state);
        if count == 0 && close != 0 {
            link.disconnect();
        }
        release(this);
    }
    S_OK
}

unsafe extern "win64" fn contained(this: This, contained: BOOL) -> HRESULT {
    (*raw(this)).lock().contained = contained != 0;
    S_OK
}

// IOleObject
unsafe extern "win64" fn set_site(this: This, site: Object) -> HRESULT {
    let link = pin(this);
    let replacement = if site.is_null() {
        None
    } else {
        match retain(site) {
            Ok(site) => Some(Arc::new(site)),
            Err(hr) => return hr,
        }
    };
    let old = std::mem::replace(&mut link.lock().site, replacement);
    drop(old);
    link.add_relative_path();
    S_OK
}

unsafe extern "win64" fn get_site(this: This, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let site = (*raw(this)).lock().site.clone();
    if let Some(site) = site {
        out.write_unaligned((*site).clone().into_raw());
    }
    S_OK
}

unsafe extern "win64" fn host_names(this: This, app: *const u16, object: *const u16) -> HRESULT {
    if app.is_null() {
        return E_INVALIDARG;
    }
    let link = pin(this);
    link.forward(5, &[app as u64, object as u64])
}

unsafe extern "win64" fn close(this: This, save: u32) -> HRESULT {
    if save > 2 {
        return E_INVALIDARG;
    }
    let link = pin(this);
    let (notify, site) = {
        let state = link.lock();
        (state.bound.is_some(), state.site.clone())
    };
    if save != 1 && dirty(this) == S_OK {
        if let Some(site) = site {
            let hr = invoke(site.as_ptr(), 3, &[]); // IOleClientSite::SaveObject
            if hr < 0 {
                return hr;
            }
        }
    }
    link.disconnect();
    if notify {
        invoke(link.notices.as_ptr(), 8, &[]);
    }
    S_OK
}

unsafe extern "win64" fn set_moniker(this: This, which: u32, mk: Object) -> HRESULT {
    if !(1..=3).contains(&which) {
        return E_INVALIDARG;
    }
    let link = pin(this);
    let replacement = if mk.is_null() {
        None
    } else {
        match retain(mk) {
            Ok(mk) => Some(Arc::new(mk)),
            Err(hr) => return hr,
        }
    };
    let old = std::mem::replace(&mut link.lock().monikers[which as usize - 1], replacement);
    drop(old);
    if which == 1 && !mk.is_null() {
        link.add_relative_path();
    }
    if which == 3 && !mk.is_null() {
        invoke(link.notices.as_ptr(), 6, &[mk as u64]);
    }
    S_OK
}

unsafe extern "win64" fn get_moniker(this: This, assign: u32, which: u32, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if !(1..=3).contains(&which) {
        return E_INVALIDARG;
    }
    let link = pin(this);
    let (stored, site) = {
        let state = link.lock();
        (
            state.monikers[which as usize - 1].clone(),
            state.site.clone(),
        )
    };
    if let Some(mk) = stored {
        return publish(out, Ok((*mk).clone()));
    }
    if let Some(site) = site {
        return publish(out, call_object(&site, 4, &[assign as u64, which as u64]));
    }
    OLE_E_CANT_GETMONIKER
}

unsafe extern "win64" fn init_data(
    this: This,
    data: Object,
    creation: BOOL,
    reserved: u32,
) -> HRESULT {
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let link = pin(this);
    if creation != 0 {
        let source = match transfer_source(data) {
            Ok(source) => source,
            Err(hr) => return hr,
        };
        link.change_source(Some(source));
    }
    link.cached(&IID_CACHE2, 6, &[data as u64])
}

unsafe extern "win64" fn clipboard_data(this: This, reserved: u32, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    if reserved != 0 {
        return E_INVALIDARG;
    }
    query(this, &IID_DATA, out)
}

unsafe extern "win64" fn verb(
    this: This,
    action: i32,
    msg: Object,
    site: Object,
    index: i32,
    hwnd: Object,
    bounds: Object,
) -> HRESULT {
    let link = pin(this);
    if let Err(hr) = link.bind(0, null_mut()) {
        return hr;
    }
    link.forward(
        11,
        &[
            action as u32 as u64,
            msg as u64,
            site as u64,
            index as u32 as u64,
            hwnd as u64,
            bounds as u64,
        ],
    )
}

unsafe extern "win64" fn enum_verbs(this: This, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    let link = pin(this);
    if link.connected().is_ok_and(|bound| bound.object.is_some()) {
        return link.forward(12, &[out as u64]);
    }
    let class = link.lock().source_class();
    super::OleRegEnumVerbs(&class, out)
}

unsafe extern "win64" fn update(this: This) -> HRESULT {
    update_link(this, null_mut())
}

unsafe extern "win64" fn up_to_date(this: This) -> HRESULT {
    let link = pin(this);
    let stamp = match link.last_change() {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let mut state = link.lock();
    state.times[1] = now_filetime();
    if stamp != 0 && stamp == state.times[2] {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn user_type(this: This, form: u32, out: *mut *mut u16) -> HRESULT {
    let link = pin(this);
    if link.connected().is_ok_and(|bound| bound.object.is_some()) {
        return link.forward(16, &[form as u64, out as u64]);
    }
    let class = link.lock().source_class();
    super::OleRegGetUserType(&class, form, out)
}

unsafe extern "win64" fn set_extent(this: This, aspect: u32, size: Object) -> HRESULT {
    pin(this).forward(17, &[aspect as u64, size as u64])
}

unsafe extern "win64" fn get_extent(this: This, aspect: u32, out: *mut [i32; 2]) -> HRESULT {
    let link = pin(this);
    let hr = link.cached(
        &IID_VIEW2,
        9,
        &[aspect as u64, u32::MAX as u64, 0, out as u64],
    );
    if hr < 0 && link.connected().is_ok_and(|bound| bound.object.is_some()) {
        return link.forward(18, &[aspect as u64, out as u64]);
    }
    hr
}

unsafe extern "win64" fn advise(this: This, sink: Object, out: *mut u32) -> HRESULT {
    let link = pin(this);
    invoke(link.notices.as_ptr(), 3, &[sink as u64, out as u64])
}

unsafe extern "win64" fn unadvise(this: This, cookie: u32) -> HRESULT {
    let link = pin(this);
    invoke(link.notices.as_ptr(), 4, &[cookie as u64])
}

unsafe extern "win64" fn enum_advise(this: This, out: Output) -> HRESULT {
    let link = pin(this);
    invoke(link.notices.as_ptr(), 5, &[out as u64])
}

unsafe extern "win64" fn misc_status(this: This, aspect: u32, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let link = pin(this);
    let class = link.lock().source_class();
    let mut flags = 0u32;
    let hr = super::OleRegGetMiscStatus(&class, aspect, &mut flags);
    if hr < 0 {
        flags = 0;
    }
    // OLEMISC_ISLINKOBJECT is intrinsic to this class.
    out.write_unaligned(flags | 0x40);
    S_OK
}

unsafe extern "win64" fn color_scheme(this: This, palette: Object) -> HRESULT {
    pin(this).forward(23, &[palette as u64])
}

// A MONIKERSTREAM is a class ID followed by IPersistStream data. Serialized
// input only selects implemented moniker classes, never arbitrary servers.
unsafe fn new_stream() -> Result<ComPtr> {
    let mut p = null_mut();
    acquired(super::CreateStreamOnHGlobal(null_mut(), 1, &mut p), p)
}

unsafe fn seek(stream: &ComPtr, origin: u32) -> Result<u64> {
    let mut position = 0u64;
    check(invoke(
        stream.as_ptr(),
        5,
        &[0, origin as u64, addr_of_mut!(position) as u64],
    ))?;
    Ok(position)
}

unsafe fn save_moniker(mk: &ComPtr) -> Result<Vec<u8>> {
    if method(mk.as_ptr(), 3).is_none() || method(mk.as_ptr(), 6).is_none() {
        return Err(OLE_E_CANT_GETMONIKER);
    }
    let mut class = Guid::ZERO;
    check(invoke(mk.as_ptr(), 3, &[addr_of_mut!(class) as u64]))?;
    if !moniker::known_class(class) {
        log::warn!("ole32!OleCreateLink: cannot persist a custom moniker class");
        return Err(OLE_E_CANT_GETMONIKER);
    }
    let stream = new_stream()?;
    check(coml2::WriteClassStm(stream.as_ptr(), &class))?;
    check(invoke(mk.as_ptr(), 6, &[stream.as_usize() as u64, 0]))?;
    let n = u32::try_from(seek(&stream, 2)?).map_err(|_| E_OUTOFMEMORY)? as usize;
    let mut data = Vec::new();
    data.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    data.resize(n, 0);
    seek(&stream, 0)?;
    read_exact(&stream, &mut data)?;
    Ok(data)
}

unsafe fn load_moniker(stream: &ComPtr) -> Result<ComPtr> {
    let mut id = [0u8; 16];
    read_exact(stream, &mut id)?;
    let class = Guid::from_bytes(id);
    let mut object = null_mut();
    let Some(hr) = moniker::create_instance(class, IID_MONIKER, null_mut(), &mut object) else {
        log::warn!("ole32!IOleLink: unsupported serialized moniker class");
        return Err(OLE_E_CANT_GETMONIKER);
    };
    let mk = acquired(hr, object)?;
    check(invoke(mk.as_ptr(), 5, &[stream.as_usize() as u64]))?;
    Ok(mk)
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (data, rest) = self.0.split_at_checked(size).ok_or(STG_E_INVALIDHEADER)?;
        self.0 = rest;
        Ok(data)
    }
    fn number(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn moniker_bytes(&mut self) -> Result<Option<&'a [u8]>> {
        let size = self.number()? as usize;
        match size {
            0 => Ok(None),
            1..20 => Err(STG_E_INVALIDHEADER),
            _ => Ok(Some(self.take(size - 4)?)),
        }
    }
}

struct Header {
    source: Source,
    options: u32,
    times: [u64; 3],
}

impl Header {
    unsafe fn encode(&self) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        for value in [0x0200_0001, 1, self.options, 0, 0] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        for mk in [self.source.relative.as_ref(), Some(&self.source.absolute)] {
            if let Some(mk) = mk {
                let bytes = save_moniker(mk)?;
                let size = u32::try_from(bytes.len() + 4).map_err(|_| E_OUTOFMEMORY)?;
                data.extend_from_slice(&size.to_le_bytes());
                data.extend_from_slice(&bytes);
            } else {
                data.extend_from_slice(&0u32.to_le_bytes());
            }
        }
        data.extend_from_slice(&u32::MAX.to_le_bytes());
        data.extend_from_slice(&self.source.class.to_bytes());
        data.extend_from_slice(&0u32.to_le_bytes()); // empty reserved display name
        data.extend_from_slice(&u32::MAX.to_le_bytes()); // Reserved2
        for time in self.times {
            data.extend_from_slice(&time.to_le_bytes());
        }
        Ok(data)
    }

    unsafe fn decode(data: &[u8]) -> Result<Self> {
        let mut reader = Reader(data);
        if reader.number()? != 0x0200_0001 || reader.number()? & !0x1000 != 1 {
            return Err(STG_E_INVALIDHEADER);
        }
        let options = match reader.number()? {
            OLEUPDATE_ONCALL => OLEUPDATE_ONCALL,
            _ => OLEUPDATE_ALWAYS,
        };
        if reader.number()? != 0 {
            return Err(STG_E_INVALIDHEADER);
        }
        reader.moniker_bytes()?; // ReservedMonikerStream
        let relative = reader.moniker_bytes()?;
        let absolute = reader.moniker_bytes()?.ok_or(STG_E_INVALIDHEADER)?;
        if reader.number()? != u32::MAX {
            return Err(STG_E_INVALIDHEADER);
        }
        let class = Guid::from_bytes(reader.take(16)?.try_into().unwrap());
        let size = reader.number()? as usize;
        let name = reader.take(size)?;
        if size % 2 != 0 || (!name.is_empty() && !name.ends_with(&[0, 0])) {
            return Err(STG_E_INVALIDHEADER);
        }
        reader.number()?; // Reserved2
        let mut times = [0u64; 3];
        for value in &mut times {
            *value = u64::from_le_bytes(reader.take(8)?.try_into().unwrap());
        }

        let decode = |bytes: &[u8]| -> Result<Arc<ComPtr>> {
            let stream = new_stream()?;
            write_exact(&stream, bytes)?;
            seek(&stream, 0)?;
            let mk = load_moniker(&stream)?;
            if seek(&stream, 1)? != bytes.len() as u64 {
                return Err(STG_E_INVALIDHEADER);
            }
            Ok(Arc::new(mk))
        };
        let source = Source {
            absolute: decode(absolute)?,
            relative: relative.map(decode).transpose()?,
            class,
        };
        Ok(Self {
            source,
            options,
            times,
        })
    }
}

// IPersistStorage. Each stream is encoded separately. Finish encoding the
// moniker before any existing stream is replaced.
unsafe extern "win64" fn link_class(_this: This, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(CLSID_LINK);
    S_OK
}

unsafe extern "win64" fn dirty(this: This) -> HRESULT {
    let link = pin(this);
    if link.lock().dirty {
        return S_OK;
    }
    link.cached(&IID_PERSIST_STORAGE, 4, &[])
}

// Run callbacks without holding the state lock. A failed operation leaves
// the object in its prior persistence mode, including a failed SaveCompleted.
unsafe fn storage_operation(
    link: &Link,
    action: impl FnOnce(StorageMode) -> Result<StorageMode>,
) -> Result<()> {
    let previous = {
        let mut state = link.lock();
        if matches!(state.storage_mode, StorageMode::Busy) {
            return Err(super::E_UNEXPECTED);
        }
        std::mem::replace(&mut state.storage_mode, StorageMode::Busy)
    };
    let result = action(previous);
    link.lock().storage_mode = result.unwrap_or(previous);
    result.map(|_| ())
}

unsafe extern "win64" fn init_new(this: This, storage: Object) -> HRESULT {
    let link = pin(this);
    status(storage_operation(&link, |previous| {
        if !matches!(previous, StorageMode::Fresh) {
            return Err(CO_E_ALREADYINITIALIZED);
        }
        if [1, 2, 15, 17].iter().any(|&n| method(storage, n).is_none()) {
            return Err(E_INVALIDARG);
        }
        check(coml2::WriteClassStg(storage, &CLSID_LINK))?;
        check(link.cached(&IID_PERSIST_STORAGE, 5, &[storage as u64]))?;
        link.lock().changed();
        Ok(StorageMode::Normal)
    }))
}

unsafe fn load_link(link: &Link, storage: Object) -> Result<()> {
    if [4, 17].iter().any(|&n| method(storage, n).is_none()) {
        return Err(E_INVALIDARG);
    }
    let revision = link.lock().revision;
    let mut class = Guid::ZERO;
    check(coml2::ReadClassStg(storage, &mut class))?;
    if class != CLSID_LINK {
        return Err(STG_E_INVALIDHEADER);
    }
    let bytes = read_stream(storage, OLE_STREAM)?.ok_or(STG_E_INVALIDHEADER)?;
    let header = Header::decode(&bytes)?;
    if link.lock().revision != revision {
        return Err(E_FAIL);
    }
    check(link.cached(&IID_PERSIST_STORAGE, 6, &[storage as u64]))?;
    let (old, bound) = {
        let mut state = link.lock();
        if state.revision != revision {
            return Err(E_FAIL);
        }
        state.options = header.options;
        state.times = header.times;
        state.revision = state.revision.wrapping_add(1);
        state.dirty = false;
        (state.source.replace(header.source), state.bound.take())
    };
    if bound.is_some() {
        link.follow();
    }
    drop(bound);
    drop(old);
    Ok(())
}

unsafe extern "win64" fn load(this: This, storage: Object) -> HRESULT {
    let link = pin(this);
    status(storage_operation(&link, |previous| {
        if !matches!(previous, StorageMode::Fresh) {
            return Err(CO_E_ALREADYINITIALIZED);
        }
        load_link(&link, storage)?;
        Ok(StorageMode::Normal)
    }))
}

unsafe fn save_link(
    link: &Link,
    storage: Object,
    same: BOOL,
    initial: bool,
) -> Result<StorageMode> {
    if [3, 15].iter().any(|&n| method(storage, n).is_none()) {
        return Err(E_INVALIDARG);
    }
    let (header, revision) = {
        let state = link.lock();
        let source = state.source.clone().ok_or(OLE_E_CANT_GETMONIKER)?;
        (
            Header {
                source,
                options: state.options,
                times: state.times,
            },
            state.revision,
        )
    };
    let bytes = header.encode()?;
    if link.lock().revision != revision {
        return Err(E_FAIL);
    }
    check(coml2::WriteClassStg(storage, &CLSID_LINK))?;
    if initial {
        // All presentation requests and both monikers have been encoded
        // before the destination is initialized. Avoid calling Save twice
        // on a custom IPersistStream for the sake of a preflight.
        check(link.cached(&IID_PERSIST_STORAGE, 5, &[storage as u64]))?;
    }
    check(link.cached(
        &IID_PERSIST_STORAGE,
        7,
        &[storage as u64, same as u32 as u64],
    ))?;
    let stream = storage_stream(storage, OLE_STREAM, 0x1001, true)?;
    write_exact(&stream, &bytes)?;
    drop(stream);
    if link.lock().revision != revision {
        return Err(E_FAIL);
    }
    Ok(StorageMode::NoScribble {
        revision,
        same: same != 0,
    })
}

unsafe extern "win64" fn save(this: This, storage: Object, same: BOOL) -> HRESULT {
    let link = pin(this);
    status(storage_operation(&link, |previous| {
        if !matches!(previous, StorageMode::Fresh | StorageMode::Normal) {
            return Err(super::E_UNEXPECTED);
        }
        let automatic = link.lock().options == OLEUPDATE_ALWAYS;
        if automatic && bind_if_running(this) == S_OK {
            // A missing server representation does not invalidate the
            // cached copy when an otherwise valid document is saved.
            let _ = link.refresh(null_mut());
        }
        save_link(&link, storage, same, false)
    }))
}

unsafe extern "win64" fn save_completed(this: This, storage: Object) -> HRESULT {
    let link = pin(this);
    let mut notify = false;
    let result = storage_operation(&link, |previous| {
        let saved = match previous {
            StorageMode::NoScribble { revision, same } => {
                (same || !storage.is_null()).then_some(revision)
            }
            StorageMode::HandsOff { saved } if !storage.is_null() => saved,
            StorageMode::HandsOff { .. } => return Err(E_INVALIDARG),
            _ => return Err(super::E_UNEXPECTED),
        };
        check(link.cached(&IID_PERSIST_STORAGE, 8, &[storage as u64]))?;
        if let Some(revision) = saved {
            let mut state = link.lock();
            if state.revision == revision {
                state.dirty = false;
            }
            notify = true;
        }
        Ok(StorageMode::Normal)
    });
    if notify {
        invoke(link.notices.as_ptr(), 7, &[]);
    }
    status(result)
}

unsafe extern "win64" fn hands_off(this: This) -> HRESULT {
    let link = pin(this);
    status(storage_operation(&link, |previous| {
        let saved = match previous {
            StorageMode::Normal => None,
            StorageMode::NoScribble { revision, .. } => Some(revision),
            _ => return Err(super::E_UNEXPECTED),
        };
        check(link.cached(&IID_PERSIST_STORAGE, 9, &[]))?;
        Ok(StorageMode::HandsOff { saved })
    }))
}

// Acquire a CF_LINKSOURCE stream, preserving its owner's separate reference
// and its seek position. The optional trailing class identifies the server.
unsafe fn stream_source(stream: Object) -> Result<Source> {
    let stream = retain(stream)?;
    let position = seek(&stream, 1)?;
    let result = (|| {
        let length = seek(&stream, 2)?;
        seek(&stream, 0)?;
        let absolute = Arc::new(load_moniker(&stream)?);
        let consumed = seek(&stream, 1)?;
        let class = match length.checked_sub(consumed) {
            Some(0) => Guid::ZERO,
            Some(16) => {
                let mut bytes = [0; 16];
                read_exact(&stream, &mut bytes)?;
                Guid::from_bytes(bytes)
            }
            _ => return Err(OLE_E_CANT_GETMONIKER),
        };
        Ok(Source {
            absolute,
            relative: None,
            class,
        })
    })();
    check(invoke(stream.as_ptr(), 5, &[position, 0, 0]))?;
    result
}

unsafe fn filename_source(handle: Object, wide: bool) -> Result<Source> {
    if handle.is_null() {
        return Err(DV_E_TYMED);
    }
    let bytes = super::data_cache::read_global(handle)?;
    let path: Vec<u16> = if wide {
        let mut units = Vec::new();
        for pair in bytes.chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            units.push(unit);
            if unit == 0 {
                break;
            }
        }
        if units.last() != Some(&0) {
            return Err(OLE_E_CANT_GETMONIKER);
        }
        units
    } else {
        let end = bytes
            .iter()
            .position(|&b| b == 0)
            .ok_or(OLE_E_CANT_GETMONIKER)?;
        let n = i32::try_from(end + 1).map_err(|_| E_INVALIDARG)?;
        let mut units = vec![0u16; n as usize];
        let written = crate::kernel32::string::MultiByteToWideChar(
            0,
            0,
            bytes.as_ptr(),
            n,
            units.as_mut_ptr(),
            n,
        );
        if written == 0 {
            return Err(OLE_E_CANT_GETMONIKER);
        }
        units
    };
    file_source(path.as_ptr())
}

unsafe fn transfer_source(data: Object) -> Result<Source> {
    for (index, (cf, tymed)) in link_formats().into_iter().enumerate() {
        if cf == 0 {
            continue;
        }
        let format = FormatEtc {
            cf,
            ptd: null_mut(),
            aspect: 1,
            index: -1,
            tymed,
        };
        let Ok(mut medium) = request_medium(data, &format) else {
            continue;
        };
        let result = if medium.tymed != tymed || medium.data.is_null() {
            Err(DV_E_TYMED)
        } else if index == 0 {
            stream_source(medium.data)
        } else {
            filename_source(medium.data, index == 1)
        };
        super::ReleaseStgMedium(addr_of_mut!(medium).cast());
        return result;
    }
    Err(OLE_E_CANT_GETMONIKER)
}

// IDataObject. A link can be copied as a moniker stream while the source is
// offline. Other formats are supplied by the aggregate's presentation cache.
fn source_request(format: FormatEtc) -> Result<bool> {
    let (cf, tymed) = link_formats()[0];
    if cf == 0 || cf != format.cf {
        return Ok(false);
    }
    if format.index != -1 || format.aspect != 1 || !format.ptd.is_null() {
        return Err(DV_E_FORMATETC);
    }
    if format.tymed & tymed == 0 {
        return Err(DV_E_TYMED);
    }
    Ok(true)
}

unsafe fn write_source(link: &Link, stream: &ComPtr) -> Result<()> {
    let mk = link.absolute()?;
    let class = link.lock().source_class();
    let encoded = save_moniker(&mk)?;
    if method(stream.as_ptr(), 4).is_none() {
        return Err(DV_E_TYMED);
    }
    write_exact(stream, &encoded)?;
    write_exact(stream, &class.to_bytes())
}

unsafe extern "win64" fn get_data(
    this: This,
    format: *const FormatEtc,
    out: *mut Medium,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(Medium::default());
    let link = pin(this);
    match read(format).and_then(source_request) {
        Err(hr) => hr,
        Ok(false) => link.data_call(3, &[format as u64, out as u64]),
        Ok(true) => status((|| {
            let stream = new_stream()?;
            write_source(&link, &stream)?;
            seek(&stream, 0)?;
            out.write_unaligned(Medium {
                tymed: 4,
                data: stream.into_raw(),
                release: null_mut(),
            });
            Ok(())
        })()),
    }
}

unsafe extern "win64" fn get_here(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
) -> HRESULT {
    let link = pin(this);
    match read(format).and_then(source_request) {
        Err(hr) => hr,
        Ok(false) => link.data_call(4, &[format as u64, medium as u64]),
        Ok(true) => status((|| {
            let medium = read(medium)?;
            if medium.tymed != 4 {
                return Err(DV_E_TYMED);
            }
            let stream = retain(medium.data)?;
            write_source(&link, &stream)
        })()),
    }
}

unsafe extern "win64" fn query_data(this: This, format: *const FormatEtc) -> HRESULT {
    let link = pin(this);
    match read(format).and_then(source_request) {
        Err(hr) => hr,
        Ok(false) => link.data_call(5, &[format as u64]),
        Ok(true) if link.lock().source.is_some() => S_OK,
        Ok(true) => DV_E_FORMATETC,
    }
}

unsafe extern "win64" fn canonical_format(
    this: This,
    format: *const FormatEtc,
    out: *mut FormatEtc,
) -> HRESULT {
    pin(this).cached(&IID_DATA, 6, &[format as u64, out as u64])
}

unsafe extern "win64" fn set_data(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
    transfer: BOOL,
) -> HRESULT {
    let link = pin(this);
    let hr = match read(format).and_then(source_request) {
        Err(hr) => hr,
        Ok(false) => link.cached(
            &IID_DATA,
            7,
            &[format as u64, medium as u64, transfer as u32 as u64],
        ),
        Ok(true) => status((|| {
            let mut incoming = read(medium)?;
            if incoming.tymed != 4
                || method(incoming.data, 2).is_none()
                || (transfer != 0
                    && !incoming.release.is_null()
                    && method(incoming.release, 2).is_none())
            {
                return Err(DV_E_TYMED);
            }
            let source = stream_source(incoming.data)?;
            link.change_source(Some(source));
            if transfer != 0 {
                super::ReleaseStgMedium(addr_of_mut!(incoming).cast());
            }
            Ok(())
        })()),
    };
    if hr >= 0 {
        link.notify_data();
    }
    hr
}

unsafe fn formats(link: &Link, direction: u32) -> Result<Vec<super::clipboard::Format>> {
    let mut result = Vec::new();
    let (cf, tymed) = link_formats()[0];
    if cf != 0 && (direction == 2 || link.lock().source.is_some()) {
        result.push(super::clipboard::Format {
            cf,
            target: Vec::new(),
            aspect: 1,
            index: -1,
            tymed,
        });
    }
    let data = link.cache(&IID_DATA)?;
    let enumeration = call_object(&data, 8, &[direction as u64])?;
    loop {
        let mut format = FormatEtc::default();
        match invoke(
            enumeration.as_ptr(),
            3,
            &[1, addr_of_mut!(format) as u64, 0],
        ) {
            S_OK => {
                let owned = super::data_cache::owned_format(&format);
                super::CoTaskMemFree(format.ptd.cast());
                let owned = owned?;
                if owned.cf != cf {
                    result.push(owned);
                }
            }
            S_FALSE => return Ok(result),
            hr => return Err(hr),
        }
    }
}

unsafe extern "win64" fn enum_formats(this: This, direction: u32, out: Output) -> HRESULT {
    if let Err(hr) = clear(out) {
        return hr;
    }
    match formats(&pin(this), direction) {
        Ok(formats) => {
            out.write_unaligned(super::clipboard::new_enumerator(Arc::new(formats), 0));
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn data_advise(
    this: This,
    format: *const FormatEtc,
    flags: u32,
    sink: Object,
    out: *mut u32,
) -> HRESULT {
    let link = pin(this);
    invoke(
        link.data_notices.as_ptr(),
        3,
        &[
            this as u64,
            format as u64,
            flags as u64,
            sink as u64,
            out as u64,
        ],
    )
}

unsafe extern "win64" fn data_unadvise(this: This, cookie: u32) -> HRESULT {
    let link = pin(this);
    invoke(link.data_notices.as_ptr(), 4, &[cookie as u64])
}

unsafe extern "win64" fn data_enumerate(this: This, out: Output) -> HRESULT {
    let link = pin(this);
    invoke(link.data_notices.as_ptr(), 5, &[out as u64])
}

unsafe fn new_link() -> Result<ComPtr> {
    static DATA: OnceLock<[usize; 12]> = OnceLock::new();
    static LINK: OnceLock<[usize; 14]> = OnceLock::new();
    static OBJECT: OnceLock<[usize; 24]> = OnceLock::new();
    static PERSIST: OnceLock<[usize; 10]> = OnceLock::new();
    static RUNNABLE: OnceLock<[usize; 8]> = OnceLock::new();
    macro_rules! iface {
        ($owner:ident, $table:ident, $($f:ident),+ $(,)?) => {{
            let table = register_vtable_once(&$table, || [
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                $($f as *const () as usize),+
            ]);
            Interface { table, owner: $owner.as_ptr().cast_mut() }
        }};
    }
    let mut data_notices = null_mut();
    let data_notices = acquired(
        super::CreateDataAdviseHolder(&mut data_notices),
        data_notices,
    )?;
    let mut notices = null_mut();
    let notices = acquired(super::CreateOleAdviseHolder(&mut notices), notices)?;
    let link = Arc::new_cyclic(|owner: &Weak<Link>| Link {
        data: iface!(
            owner,
            DATA,
            get_data,
            get_here,
            query_data,
            canonical_format,
            set_data,
            enum_formats,
            data_advise,
            data_unadvise,
            data_enumerate
        ),
        data_notices,
        link: iface!(
            owner,
            LINK,
            set_options,
            get_options,
            set_source,
            get_source,
            set_name,
            get_name,
            bind,
            bind_if_running,
            get_bound,
            unbind,
            update_link
        ),
        object: iface!(
            owner,
            OBJECT,
            set_site,
            get_site,
            host_names,
            close,
            set_moniker,
            get_moniker,
            init_data,
            clipboard_data,
            verb,
            enum_verbs,
            update,
            up_to_date,
            source_class,
            user_type,
            set_extent,
            get_extent,
            advise,
            unadvise,
            enum_advise,
            misc_status,
            color_scheme
        ),
        persist: iface!(
            owner,
            PERSIST,
            link_class,
            dirty,
            init_new,
            load,
            save,
            save_completed,
            hands_off
        ),
        runnable: iface!(
            owner,
            RUNNABLE,
            source_class,
            run,
            is_running,
            lock_running,
            contained
        ),
        cache: OnceLock::new(),
        notices,
        state: Mutex::new(State {
            options: OLEUPDATE_ALWAYS,
            ..State::default()
        }),
    });
    let p = Arc::into_raw(link).cast_mut();
    let identity = addr_of_mut!((*p).link).cast();
    let owner = ComPtr::from_raw(identity).unwrap();
    let mut cache = null_mut();
    let cache = acquired(
        super::CreateDataCache(identity, &CLSID_LINK, &IID_UNKNOWN, &mut cache),
        cache,
    )?;
    (*p).cache.set(cache).map_err(|_| E_FAIL)?;
    Ok(owner)
}

pub(super) fn known_class(class: Guid) -> bool {
    class == CLSID_LINK
}

pub(super) unsafe fn create_instance(
    class: Guid,
    iid: Guid,
    outer: Object,
    out: Output,
) -> Option<HRESULT> {
    if !known_class(class) {
        return None;
    }
    if let Err(hr) = clear(out) {
        return Some(hr);
    }
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(publish(
        out,
        new_link().and_then(|link| link.query_interface(&iid)),
    ))
}

enum Origin {
    Moniker(Object),
    File(*const u16),
    Transfer(Object),
}

unsafe fn file_source(path: *const u16) -> Result<Source> {
    let path = registry::checked_filename(path)?;
    let filename = String::from_utf16(&path[..path.len() - 1]).map_err(|_| E_INVALIDARG)?;
    if crate::path::is_unc_path(&filename) {
        log::warn!("ole32!OleCreateLinkToFile: remote file monikers are not local OLE sources");
        return Err(0x8003_0002u32 as HRESULT);
    }
    if filename.is_empty() {
        return Err(0x8003_0002u32 as HRESULT); // STG_E_FILENOTFOUND
    }
    let mut mk = null_mut();
    let mk = acquired(super::CreateFileMoniker(path.as_ptr(), &mut mk), mk)?;
    let mut class = Guid::ZERO;
    // A running in-process server can already have registered this file
    // moniker, including before the first save to the virtual drive.
    let ctx = context(null_mut())?;
    if invoke(mk.as_ptr(), 15, &[ctx.as_usize() as u64, 0, 0]) != S_OK {
        if !registry::mounted_file(&filename) {
            return Err(0x8003_0002u32 as HRESULT);
        }
        if super::GetClassFile(path.as_ptr(), &mut class) < 0 || class == Guid::ZERO {
            log::warn!(
                "ole32!OleCreateLinkToFile: non-OLE file packaging requires Windows Packager"
            );
            return Err(OLE_E_CANT_BINDTOSOURCE);
        }
    }
    Ok(Source {
        absolute: Arc::new(mk),
        relative: None,
        class,
    })
}

struct Presentations {
    extended: bool,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Object,
    connections: *mut u32,
}

impl Presentations {
    fn single(render: u32, format: *const c_void) -> Self {
        let given = !format.is_null() && matches!(render, OLERENDER_DRAW | OLERENDER_FORMAT);
        Self {
            extended: false,
            flags: 0,
            render,
            count: u32::from(given),
            advisory: if given {
                &ADVF_PRIMEFIRST
            } else {
                std::ptr::null()
            },
            formats: if given { format } else { std::ptr::null() },
            sink: null_mut(),
            connections: null_mut(),
        }
    }
}

unsafe fn create(
    origin: Origin,
    iid: *const Guid,
    spec: Presentations,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = clear(out) {
        return hr;
    }
    if storage.is_null()
        || iid.is_null()
        || spec.flags & !OLECREATE_LEAVERUNNING != 0
        || [1, 2, 3, 15, 17]
            .iter()
            .any(|&slot| method(storage, slot).is_none())
    {
        return E_INVALIDARG;
    }
    let result = (|| {
        let iid = read(iid)?;
        let rendering = Rendering::capture_link(
            spec.extended,
            spec.render,
            spec.count,
            spec.advisory,
            spec.formats,
            spec.sink,
            spec.connections,
        )?;
        let (source, transfer) = match origin {
            Origin::Moniker(mk) => {
                if mk.is_null() {
                    return Err(E_INVALIDARG);
                }
                let source = Source {
                    absolute: Arc::new(retain(mk)?),
                    relative: None,
                    class: Guid::ZERO,
                };
                (source, None)
            }
            Origin::File(path) => (file_source(path)?, None),
            Origin::Transfer(data) => {
                if data.is_null() {
                    return Err(E_INVALIDARG);
                }
                (transfer_source(data)?, Some(retain(data)?))
            }
        };
        let identity = new_link()?;
        let answer = identity.query_interface(&iid)?;
        let this: This = identity.as_ptr().cast();
        let link = pin(this);
        check(set_site(this, site))?;
        link.change_source(Some(source));
        if transfer.is_none() || spec.flags & OLECREATE_LEAVERUNNING != 0 {
            link.bind(0, null_mut())
                .map_err(|_| OLE_E_CANT_BINDTOSOURCE)?;
        } else {
            // A paste can supply the presentation without a running server.
            bind_if_running(this);
        }
        let advise = if spec.sink.is_null() {
            // Default caching keeps a separate IOleCache registration and
            // an owned presentation for each FORMATETC. A pasted object can
            // supply these without starting its original source.
            rendering.apply(None, &identity, false)?;
            if matches!(spec.render, OLERENDER_DRAW | OLERENDER_FORMAT) {
                if let Some(data) = transfer.as_ref() {
                    let hr = link.cached(&IID_CACHE2, 6, &[data.as_usize() as u64]);
                    if hr < 0 {
                        if link.connected().is_err() {
                            return Err(hr);
                        }
                        link.refresh(null_mut())?;
                    }
                } else {
                    link.refresh(null_mut())?;
                }
            }
            None
        } else {
            Some(rendering)
        };
        storage_operation(&link, |_| save_link(&link, storage, 1, true))?;
        check(save_completed(this, null_mut()))?;
        if let Some(rendering) = advise {
            // The client is its own cache. Publish DAdvise cookies only
            // after persistence succeeds. Rendering rolls back any partially
            // established registrations when a subsequent call fails.
            link.lock().priming = transfer.map(Arc::new);
            let hr = rendering.apply(None, &identity, false);
            let old = link.lock().priming.take();
            drop(old);
            hr?;
        }
        Ok(answer)
    })();
    publish(out, result)
}

pub unsafe extern "win64" fn OleCreateLink(
    moniker: Object,
    iid: *const Guid,
    render: u32,
    format: *const c_void,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    create(
        Origin::Moniker(moniker),
        iid,
        Presentations::single(render, format),
        site,
        storage,
        out,
    )
}

pub unsafe extern "win64" fn OleCreateLinkFromData(
    source: Object,
    iid: *const Guid,
    render: u32,
    format: *const c_void,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    create(
        Origin::Transfer(source),
        iid,
        Presentations::single(render, format),
        site,
        storage,
        out,
    )
}

pub unsafe extern "win64" fn OleCreateLinkToFile(
    filename: *const u16,
    iid: *const Guid,
    render: u32,
    format: *const c_void,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    create(
        Origin::File(filename),
        iid,
        Presentations::single(render, format),
        site,
        storage,
        out,
    )
}

pub unsafe extern "win64" fn OleCreateLinkEx(
    moniker: Object,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Object,
    connections: *mut u32,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    create(
        Origin::Moniker(moniker),
        iid,
        Presentations {
            extended: true,
            flags,
            render,
            count,
            advisory,
            formats,
            sink,
            connections,
        },
        site,
        storage,
        out,
    )
}

pub unsafe extern "win64" fn OleCreateLinkFromDataEx(
    source: Object,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Object,
    connections: *mut u32,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    create(
        Origin::Transfer(source),
        iid,
        Presentations {
            extended: true,
            flags,
            render,
            count,
            advisory,
            formats,
            sink,
            connections,
        },
        site,
        storage,
        out,
    )
}

pub unsafe extern "win64" fn OleCreateLinkToFileEx(
    filename: *const u16,
    iid: *const Guid,
    flags: u32,
    render: u32,
    count: u32,
    advisory: *const u32,
    formats: *const c_void,
    sink: Object,
    connections: *mut u32,
    site: Object,
    storage: Object,
    out: Output,
) -> HRESULT {
    create(
        Origin::File(filename),
        iid,
        Presentations {
            extended: true,
            flags,
            render,
            count,
            advisory,
            formats,
            sink,
            connections,
        },
        site,
        storage,
        out,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_release, com_release, register_vtable, ComObj};
    use crate::kernel32::memory::{GlobalAlloc, GlobalLock, GlobalUnlock};
    use crate::misc::ole32::{
        self, clipboard::Medium, CoInitialize, CoUninitialize, GetRunningObjectTable, OleLoad,
    };
    use crate::strings::to_wide_z;
    use std::sync::atomic::AtomicU32;

    const CLSID_DIB: Guid = guid("00000316-0000-0000-c000-000000000046");
    const INVALID: Guid = guid("914bfa53-6189-4395-ba2e-4029d1281502");

    struct Init;
    impl Init {
        unsafe fn new() -> Self {
            assert!(CoInitialize(null_mut()) >= 0);
            Self
        }
    }
    impl Drop for Init {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }

    unsafe fn storage() -> ComPtr {
        let mut bytes = null_mut();
        assert_eq!(
            coml2::CreateILockBytesOnHGlobal(null_mut(), 1, &mut bytes),
            S_OK
        );
        let mut value = null_mut();
        assert_eq!(
            coml2::StgCreateDocfileOnILockBytes(bytes, 0x1012, 0, &mut value),
            S_OK
        );
        com_call_release(bytes);
        ComPtr::from_raw(value).unwrap()
    }

    fn dib_format() -> FormatEtc {
        FormatEtc {
            cf: 8,
            aspect: 1,
            index: -1,
            tymed: 1,
            ptd: null_mut(),
        }
    }

    unsafe fn paint(cache: &ComPtr, color: u32) {
        let mut bytes = [0u8; 44];
        bytes[..4].copy_from_slice(&40u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&[1, 0, 32, 0]);
        bytes[20..24].copy_from_slice(&4u32.to_le_bytes());
        bytes[24..28].copy_from_slice(&1000u32.to_le_bytes());
        bytes[28..32].copy_from_slice(&1000u32.to_le_bytes());
        bytes[40..].copy_from_slice(&color.to_le_bytes());
        put_bytes(cache, dib_format(), &bytes);
    }

    unsafe fn put_bytes(cache: &ComPtr, mut format: FormatEtc, bytes: &[u8]) {
        let h = GlobalAlloc(2, bytes.len());
        let ptr = GlobalLock(h);
        assert!(!ptr.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        GlobalUnlock(h);
        let mut medium = Medium {
            tymed: 1,
            data: h,
            release: null_mut(),
        };
        assert_eq!(
            invoke(
                cache.as_ptr(),
                7,
                &[addr_of_mut!(format) as u64, addr_of_mut!(medium) as u64, 1]
            ),
            S_OK
        );
    }

    unsafe fn pixel(link: &ComPtr) -> u32 {
        let data = link.query_interface(&IID_DATA).unwrap();
        let format = dib_format();
        let mut medium = request_medium(data.as_ptr(), &format).unwrap();
        let bytes = GlobalLock(medium.data).cast::<u8>();
        assert!(!bytes.is_null());
        let color = bytes.add(40).cast::<u32>().read_unaligned();
        GlobalUnlock(medium.data);
        ole32::ReleaseStgMedium(addr_of_mut!(medium).cast());
        color
    }

    #[test]
    fn linked_factory_identity_options_and_failure_outputs() {
        unsafe {
            assert!(known_class(CLSID_LINK));
            assert!(!known_class(CLSID_DIB));
            let mut slots = [0x35u8; 10];
            let out = slots.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(create_instance(CLSID_DIB, IID_LINK, null_mut(), out), None);
            assert_eq!(
                create_instance(CLSID_LINK, IID_LINK, out.cast(), out),
                Some(CLASS_E_NOAGGREGATION)
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                create_instance(CLSID_LINK, INVALID, null_mut(), out),
                Some(E_NOINTERFACE)
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                create_instance(CLSID_LINK, IID_LINK, null_mut(), out),
                Some(S_OK)
            );
            let link = ComPtr::from_raw(out.read_unaligned()).unwrap();
            assert_eq!((slots[0], slots[9]), (0x35, 0x35));
            for iid in [
                IID_LINK,
                IID_OBJECT,
                IID_PERSIST,
                IID_PERSIST_STORAGE,
                IID_IRUNNABLE_OBJECT,
                IID_CACHE,
                IID_CACHE2,
                IID_VIEW2,
                IID_DATA,
            ] {
                let other = link.query_interface(&iid).unwrap();
                let identity = other.query_interface(&IID_UNKNOWN).unwrap();
                assert_eq!(identity.as_ptr(), link.as_ptr());
            }
            let mut options = [0u8; 5];
            let p = options.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(invoke(link.as_ptr(), 4, &[p as u64]), S_OK);
            assert_eq!(p.read_unaligned(), OLEUPDATE_ALWAYS);
            assert_eq!(invoke(link.as_ptr(), 3, &[2]), E_INVALIDARG);
            assert_eq!(invoke(link.as_ptr(), 3, &[3]), S_OK);
            assert_eq!(invoke(link.as_ptr(), 4, &[p as u64]), S_OK);
            assert_eq!(p.read_unaligned(), OLEUPDATE_ONCALL);
            assert_eq!(invoke(link.as_ptr(), 6, &[out as u64]), MK_E_UNAVAILABLE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(invoke(link.as_ptr(), 11, &[out as u64]), E_FAIL);
            assert_eq!(invoke(link.as_ptr(), 9, &[2, 0]), E_INVALIDARG);
            assert_eq!(invoke(link.as_ptr(), 9, &[0, 0]), E_FAIL);
            let runnable = link.query_interface(&IID_IRUNNABLE_OBJECT).unwrap();
            assert_eq!(invoke(runnable.as_ptr(), 6, &[1, 0]), S_OK);
            assert_eq!(invoke(runnable.as_ptr(), 6, &[0, 1]), S_OK);
            assert_eq!(invoke(runnable.as_ptr(), 6, &[0, 0]), ole32::E_UNEXPECTED);
            drop(runnable);
            assert_eq!(com_call_release(link.into_raw()), 0);
        }
    }

    #[test]
    fn linked_bad_packets_do_not_activate_an_unknown_class() {
        unsafe {
            let mut packet = Vec::new();
            for value in [0x0200_0001u32, 1, 1, 0, 0, 0, 20] {
                packet.extend_from_slice(&value.to_le_bytes());
            }
            packet.extend_from_slice(&INVALID.to_bytes());
            packet.extend_from_slice(&u32::MAX.to_le_bytes());
            packet.extend_from_slice(&CLSID_DIB.to_bytes());
            packet.extend_from_slice(&[0; 32]);
            let mut no_moniker = packet.clone();
            no_moniker[24..28].fill(0);
            assert!(matches!(
                Header::decode(&no_moniker),
                Err(STG_E_INVALIDHEADER)
            ));
            for end in 0..packet.len() {
                assert!(
                    Header::decode(&packet[..end]).is_err(),
                    "accepted truncated header {end}"
                );
            }
            assert!(matches!(
                Header::decode(&packet),
                Err(OLE_E_CANT_GETMONIKER)
            ));
        }
    }

    unsafe fn file(path: &[u16]) -> ComPtr {
        let mut out = null_mut();
        assert_eq!(ole32::CreateFileMoniker(path.as_ptr(), &mut out), S_OK);
        ComPtr::from_raw(out).unwrap()
    }

    unsafe fn transfer_copy(data: &ComPtr, color: u32) {
        assert_eq!(ole32::OleQueryLinkFromData(data.as_ptr()), S_OK);
        let stg = storage();
        let mut out = null_mut();
        let format = dib_format();
        assert_eq!(
            OleCreateLinkFromData(
                data.as_ptr(),
                &IID_LINK,
                OLERENDER_FORMAT,
                addr_of!(format).cast(),
                null_mut(),
                stg.as_ptr(),
                &mut out,
            ),
            S_OK
        );
        let copy = ComPtr::from_raw(out).unwrap();
        assert_eq!(pixel(&copy), color);
    }

    unsafe fn filename_data(cf: u16, bytes: &[u8]) -> ComPtr {
        let mut out = null_mut();
        assert_eq!(
            ole32::CreateDataCache(null_mut(), &Guid::ZERO, &IID_CACHE2, &mut out),
            S_OK
        );
        let cache = ComPtr::from_raw(out).unwrap();
        let format = FormatEtc { cf, ..dib_format() };
        let mut id = 0u32;
        assert_eq!(
            invoke(
                cache.as_ptr(),
                3,
                &[addr_of!(format) as u64, 0, addr_of_mut!(id) as u64]
            ),
            0x0004_0170 // CACHE_S_FORMATETC_NOTSUPPORTED. HGLOBAL data is still cacheable.
        );
        assert_ne!(id, 0);
        put_bytes(&cache, format, bytes);
        cache.query_interface(&IID_DATA).unwrap()
    }

    type Extended<T> = unsafe extern "win64" fn(
        T,
        *const Guid,
        u32,
        u32,
        u32,
        *const u32,
        *const c_void,
        Object,
        *mut u32,
        Object,
        Object,
        Output,
    ) -> HRESULT;

    type Notices = Mutex<Vec<(u16, u32)>>;

    unsafe extern "win64" fn listener_query(
        this: *mut ComObj<Notices>,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        crate::com::qi_helper(
            this,
            iid,
            out,
            &[guid("0000010f-0000-0000-c000-000000000046")],
        )
    }

    unsafe extern "win64" fn changed(
        this: *mut ComObj<Notices>,
        raw: *const FormatEtc,
        medium: *const Medium,
    ) {
        let format = raw.read_unaligned();
        let medium = medium.read_unaligned();
        let mut color = 0;
        if medium.tymed == 1 {
            let bytes = GlobalLock(medium.data).cast::<u8>();
            if !bytes.is_null() {
                color = bytes.add(40).cast::<u32>().read_unaligned();
                GlobalUnlock(medium.data);
            }
        }
        (*this).inner.lock().unwrap().push((format.cf, color));
    }

    unsafe fn data_listener() -> *mut ComObj<Notices> {
        static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                listener_query as *const () as usize,
                com_add_ref::<Notices> as *const () as usize,
                com_release::<Notices> as *const () as usize,
                changed as *const () as usize,
            ]
        });
        ComObj::new(table, Mutex::new(Vec::new()))
    }

    unsafe fn connect_data(link: &Link, source: &ComPtr) {
        let binding = Arc::new(Binding {
            identity: source.clone(),
            data: Some(source.clone()),
            object: None,
            _container: None,
            subscription: OnceLock::new(),
            refreshing: AtomicBool::new(false),
        });
        let previous = link.lock().bound.replace(binding);
        assert!(previous.is_none());
        link.follow();
    }

    #[test]
    fn linked_live_unbind_during_advise_does_not_restart_the_cache() {
        struct Source {
            link: This,
            calls: AtomicU32,
        }
        unsafe extern "win64" fn advise(
            this: *mut ComObj<Source>,
            _format: *const FormatEtc,
            _flags: u32,
            _sink: Object,
            cookie: *mut u32,
        ) -> HRESULT {
            cookie.write_unaligned(0);
            (*this).inner.calls.fetch_add(1, Ordering::Relaxed);
            unbind((*this).inner.link);
            0x80040003u32 as HRESULT // OLE_E_ADVISENOTSUPPORTED
        }
        unsafe extern "win64" fn unadvise(_this: *mut ComObj<Source>, _cookie: u32) -> HRESULT {
            0x80040004u32 as HRESULT // OLE_E_NOCONNECTION
        }
        unsafe {
            let link = new_link().unwrap();
            let owner = pin(link.as_ptr().cast());
            let format = dib_format();
            let mut cookie = 0u32;
            assert_eq!(
                owner.cached(
                    &IID_CACHE2,
                    3,
                    &[addr_of!(format) as u64, 0, addr_of_mut!(cookie) as u64]
                ),
                S_OK
            );
            let listener = data_listener();
            let data = link.query_interface(&IID_DATA).unwrap();
            assert_eq!(
                data_advise(
                    data.as_ptr().cast(),
                    &format,
                    0,
                    listener.cast(),
                    &mut cookie
                ),
                S_OK
            );

            let mut vt = [0usize; 11];
            vt[1] = com_add_ref::<Source> as *const () as usize;
            vt[2] = com_release::<Source> as *const () as usize;
            vt[9] = advise as *const () as usize;
            vt[10] = unadvise as *const () as usize;
            let vt = register_vtable(vt);
            let object = ComObj::new(
                vt.as_ptr(),
                Source {
                    link: link.as_ptr().cast(),
                    calls: AtomicU32::new(0),
                },
            );
            let source = ComPtr::from_raw(object.cast()).unwrap();
            connect_data(&owner, &source);
            assert!(owner.lock().bound.is_none());
            assert_eq!((*object).inner.calls.load(Ordering::Relaxed), 1);
            assert_eq!(data_unadvise(data.as_ptr().cast(), cookie), S_OK);
            assert_eq!(ComObj::release(listener), 0);
        }
    }

    #[test]
    fn linked_live_data_advises_pair_remote_cookies_and_ignore_old_sinks() {
        unsafe {
            let sender = new_link().unwrap();
            let source = sender.query_interface(&IID_DATA).unwrap();
            let publisher = pin(sender.as_ptr().cast());
            let mut cache = null_mut();
            assert_eq!(
                ole32::CreateDataCache(null_mut(), &CLSID_DIB, &IID_CACHE2, &mut cache),
                S_OK
            );
            let cache = ComPtr::from_raw(cache).unwrap();
            paint(&cache, 0x0011_824e);
            let payload = cache.query_interface(&IID_DATA).unwrap();
            publisher.lock().priming = Some(Arc::new(payload));

            let recipient = new_link().unwrap();
            let data = recipient.query_interface(&IID_DATA).unwrap();
            let owner = pin(recipient.as_ptr().cast());
            connect_data(&owner, &source);
            let listener = data_listener();
            let format = dib_format();
            let subscribe = |flags| {
                let mut cookie = 0u32;
                assert_eq!(
                    invoke(
                        data.as_ptr(),
                        9,
                        &[
                            addr_of!(format) as u64,
                            flags,
                            listener as u64,
                            addr_of_mut!(cookie) as u64,
                        ]
                    ),
                    S_OK
                );
                assert_ne!(cookie, 0);
                cookie as u64
            };
            let remote = || {
                let cursor = call_object(&source, 11, &[]).unwrap();
                let mut row = ole32::advisory::StatData::default();
                let hr = invoke(cursor.as_ptr(), 3, &[1, addr_of_mut!(row) as u64, 0]);
                if hr == S_OK {
                    assert!(row.format.ptd.is_null());
                    assert_ne!(row.cookie, 0);
                    Some(ComPtr::from_raw(row.sink).unwrap())
                } else {
                    assert_eq!(hr, S_FALSE);
                    None
                }
            };
            let first = subscribe(0);
            let old = remote().unwrap();
            publisher.notify_data();
            assert_eq!(*(*listener).inner.lock().unwrap(), [(8, 0x0011_824e)]);
            assert_eq!(invoke(data.as_ptr(), 10, &[first]), S_OK);
            assert!(remote().is_none());
            let once = subscribe(4); // ADVF_ONLYONCE
            assert_eq!(first, once);
            let empty = Medium::default();
            invoke(
                old.as_ptr(),
                3,
                &[addr_of!(format) as u64, addr_of!(empty) as u64],
            );
            assert_eq!((*listener).inner.lock().unwrap().len(), 1);
            paint(&cache, 0x0041_3f02);
            publisher.notify_data();
            publisher.notify_data();
            assert_eq!(
                *(*listener).inner.lock().unwrap(),
                [(8, 0x0011_824e), (8, 0x0041_3f02)]
            );
            assert!(remote().is_none());
            assert!(invoke(data.as_ptr(), 10, &[once]) < 0);

            let permanent = subscribe(0);
            assert!(remote().is_some());
            owner.disconnect();
            assert!(remote().is_none());
            publisher.notify_data();
            assert_eq!((*listener).inner.lock().unwrap().len(), 2);
            connect_data(&owner, &source);
            publisher.notify_data();
            assert_eq!((*listener).inner.lock().unwrap().len(), 3);
            assert_eq!(invoke(data.as_ptr(), 10, &[permanent]), S_OK);
            assert!(remote().is_none());
            assert_eq!(ComObj::release(listener), 0);
        }
    }

    #[test]
    fn linked_extended_uses_distinct_advises_and_rolls_back_cache_failure() {
        unsafe {
            let by_moniker: Extended<Object> = OleCreateLinkEx;
            let by_data: Extended<Object> = OleCreateLinkFromDataEx;
            let by_file: Extended<*const u16> = OleCreateLinkToFileEx;
            for (name, handler) in [
                ("OleCreateLinkEx", by_moniker as *const ()),
                ("OleCreateLinkFromDataEx", by_data as *const ()),
                ("OleCreateLinkToFileEx", by_file as *const ()),
            ] {
                assert_eq!(crate::lookup("ole32.dll", name), Some(handler));
            }
            let identity = new_link().unwrap();
            let handler = pin(identity.as_ptr().cast());
            let data = identity.query_interface(&IID_DATA).unwrap();
            let format = dib_format();
            let invalid = FormatEtc { tymed: 4, ..format };
            let wrong = [format, invalid];
            let flags = [ADVF_PRIMEFIRST, 0];
            let rejected = Rendering::capture_link(
                true,
                OLERENDER_FORMAT,
                2,
                flags.as_ptr(),
                wrong.as_ptr().cast(),
                null_mut(),
                null_mut(),
            )
            .unwrap();
            assert_eq!(rejected.apply(None, &identity, false), Err(DV_E_TYMED));
            // Format 1 succeeded before format 2 failed. Its cookie has
            // been revoked and no stale registration is visible.
            assert_eq!(
                invoke(data.as_ptr(), 5, &[addr_of!(format) as u64]),
                S_FALSE
            );

            let mut cache = null_mut();
            assert_eq!(
                ole32::CreateDataCache(null_mut(), &CLSID_DIB, &IID_CACHE2, &mut cache),
                S_OK
            );
            let cache = ComPtr::from_raw(cache).unwrap();
            paint(&cache, 0x00a2_8b33);
            let payload = cache.query_interface(&IID_DATA).unwrap();
            handler.lock().priming = Some(Arc::new(payload));
            let methods = register_vtable([
                listener_query as *const () as usize,
                com_add_ref::<Notices> as *const () as usize,
                com_release::<Notices> as *const () as usize,
                changed as *const () as usize,
            ]);
            let listener: *mut ComObj<Notices> =
                ComObj::new(methods.as_ptr(), Mutex::new(Vec::new()));
            let mut outputs = [0xb6u8; 10];
            let cookies = outputs.as_mut_ptr().add(1).cast::<u32>();
            let good = [format, format];
            assert!(matches!(
                Rendering::capture_link(
                    true,
                    OLERENDER_FORMAT,
                    2,
                    flags.as_ptr(),
                    good.as_ptr().cast(),
                    null_mut(),
                    cookies,
                ),
                Err(E_INVALIDARG)
            ));
            let plan = Rendering::capture_link(
                true,
                OLERENDER_FORMAT,
                2,
                flags.as_ptr(),
                good.as_ptr().cast(),
                listener.cast(),
                cookies,
            )
            .unwrap();
            assert_eq!(&outputs[1..9], &[0; 8]);
            plan.apply(None, &identity, false).unwrap();
            let first = cookies.read_unaligned();
            let second = cookies.add(1).read_unaligned();
            assert_ne!(first, 0);
            assert_ne!(second, 0);
            assert_ne!(first, second);
            assert_eq!((outputs[0], outputs[9]), (0xb6, 0xb6));
            assert_eq!(*(*listener).inner.lock().unwrap(), [(8, 0x00a2_8b33)]);
            assert_eq!(invoke(data.as_ptr(), 10, &[first as u64]), S_OK);
            assert!(invoke(data.as_ptr(), 10, &[first as u64]) < 0);
            paint(&cache, 0x0042_7812);
            handler.notify_data();
            assert_eq!(
                *(*listener).inner.lock().unwrap(),
                [(8, 0x00a2_8b33), (8, 0x0042_7812)]
            );
            // The remaining registration is released with the link.
            drop(handler);
            drop(identity);
            drop(data);
            assert_eq!(ComObj::release(listener), 0);
        }
    }

    #[test]
    fn linked_rot_source_update_storage_reload_and_class_change() {
        unsafe {
            let _init = Init::new();
            let mut out = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut out), S_OK);
            let table = ComPtr::from_raw(out).unwrap();
            let name = to_wide_z(r"C:\ole-source-local-01.dat");
            let mk = file(&name);
            assert_eq!(
                ole32::CreateDataCache(null_mut(), &CLSID_DIB, &IID_CACHE2, &mut out),
                S_OK
            );
            let cache = ComPtr::from_raw(out).unwrap();
            paint(&cache, 0x0012_3456);
            let mut cookie = 0u32;
            assert_eq!(
                invoke(
                    table.as_ptr(),
                    3,
                    &[
                        1,
                        cache.as_usize() as u64,
                        mk.as_usize() as u64,
                        addr_of_mut!(cookie) as u64
                    ]
                ),
                S_OK
            );
            let stg = storage();
            let format = dib_format();
            let create: unsafe extern "win64" fn(
                Object,
                *const Guid,
                u32,
                *const c_void,
                Object,
                Object,
                Output,
            ) -> HRESULT = OleCreateLink;
            assert_eq!(
                crate::lookup("ole32.dll", "OleCreateLink"),
                Some(create as *const ())
            );
            assert_eq!(
                create(
                    mk.as_ptr(),
                    &IID_LINK,
                    2,
                    addr_of!(format).cast(),
                    null_mut(),
                    stg.as_ptr(),
                    &mut out
                ),
                S_OK
            );
            let link = ComPtr::from_raw(out).unwrap();
            assert_eq!(pixel(&link), 0x0012_3456);
            let formats = link_formats();
            let data = link.query_interface(&IID_DATA).unwrap();
            let enumeration = call_object(&data, 8, &[1]).unwrap();
            for (cf, tymed) in [formats[0], (8, 1)] {
                let mut offered = FormatEtc::default();
                assert_eq!(
                    invoke(
                        enumeration.as_ptr(),
                        3,
                        &[1, addr_of_mut!(offered) as u64, 0]
                    ),
                    S_OK
                );
                assert_eq!((offered.cf, offered.tymed), (cf, tymed));
                assert_eq!((offered.index, offered.aspect), (-1, 1));
                assert!(offered.ptd.is_null());
            }
            transfer_copy(&data, 0x0012_3456);
            let wide = name
                .iter()
                .copied()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            transfer_copy(&filename_data(formats[1].0, &wide), 0x0012_3456);
            transfer_copy(
                &filename_data(formats[2].0, b"C:\\ole-source-local-01.dat\0"),
                0x0012_3456,
            );
            let bound = call_object(&link, 11, &[]).unwrap();
            assert_eq!(
                bound.as_ptr(),
                cache.query_interface(&IID_UNKNOWN).unwrap().as_ptr()
            );
            let source = call_object(&link, 6, &[]).unwrap();
            assert_eq!(invoke(source.as_ptr(), 13, &[mk.as_usize() as u64]), S_OK);
            let mut returned = null_mut::<u16>();
            assert_eq!(
                invoke(link.as_ptr(), 8, &[addr_of_mut!(returned) as u64]),
                S_OK
            );
            assert_eq!(registry::checked_filename(returned).unwrap(), name);
            ole32::CoTaskMemFree(returned.cast());
            let mut class = Guid::ZERO;
            assert_eq!(coml2::ReadClassStg(stg.as_ptr(), &mut class), S_OK);
            assert!(class == CLSID_LINK);
            let bytes = read_stream(stg.as_ptr(), OLE_STREAM).unwrap().unwrap();
            assert_eq!(&bytes[..8], &[1, 0, 0, 2, 1, 0, 0, 0]);
            let header = Header::decode(&bytes).unwrap();
            assert!(header.source.class == CLSID_DIB);
            assert!(header.source.relative.is_none());
            assert_eq!(invoke(link.as_ptr(), 12, &[]), S_OK);
            assert_eq!(
                invoke(link.as_ptr(), 11, &[addr_of_mut!(out) as u64]),
                E_FAIL
            );
            assert_eq!(invoke(link.as_ptr(), 10, &[]), S_OK);
            paint(&cache, 0x0065_4321);
            assert_eq!(invoke(link.as_ptr(), 13, &[0]), S_OK);
            assert_eq!(pixel(&link), 0x0065_4321);
            let ole = link.query_interface(&IID_OBJECT).unwrap();
            let mut size = [0i32; 2];
            assert_eq!(
                invoke(ole.as_ptr(), 18, &[1, size.as_mut_ptr() as u64]),
                S_OK
            );
            assert_eq!(size, [100, 100]);
            let persist = link.query_interface(&IID_PERSIST_STORAGE).unwrap();
            assert_eq!(invoke(persist.as_ptr(), 4, &[]), S_OK);
            assert_eq!(
                invoke(persist.as_ptr(), 7, &[stg.as_usize() as u64, 1]),
                S_OK
            );
            assert_eq!(invoke(persist.as_ptr(), 8, &[0]), S_OK);
            assert_eq!(invoke(persist.as_ptr(), 4, &[]), S_FALSE);

            let stg2 = storage();
            let by_file: unsafe extern "win64" fn(
                *const u16,
                *const Guid,
                u32,
                *const c_void,
                Object,
                Object,
                Output,
            ) -> HRESULT = OleCreateLinkToFile;
            assert_eq!(
                crate::lookup("ole32.dll", "OleCreateLinkToFile"),
                Some(by_file as *const ())
            );
            assert_eq!(
                by_file(
                    name.as_ptr(),
                    &IID_OBJECT,
                    1,
                    std::ptr::null(),
                    null_mut(),
                    stg2.as_ptr(),
                    &mut out
                ),
                S_OK
            );
            let file_link = ComPtr::from_raw(out).unwrap();
            assert_eq!(pixel(&file_link), 0x0065_4321);
            drop(file_link);
            assert_eq!(
                invoke(
                    link.as_ptr(),
                    5,
                    &[mk.as_usize() as u64, &INVALID as *const Guid as u64]
                ),
                S_OK
            );
            assert_eq!(invoke(link.as_ptr(), 9, &[0, 0]), OLE_E_CLASSDIFF);
            assert_eq!(invoke(link.as_ptr(), 9, &[1, 0]), S_OK);
            assert_eq!(invoke(link.as_ptr(), 5, &[0, 0]), S_OK);
            assert_eq!(
                invoke(link.as_ptr(), 6, &[addr_of_mut!(out) as u64]),
                MK_E_UNAVAILABLE
            );
            assert_eq!(invoke(table.as_ptr(), 4, &[cookie as u64]), S_OK);

            assert_eq!(
                OleLoad(
                    stg.as_ptr(),
                    IID_LINK.to_bytes().as_ptr(),
                    null_mut(),
                    &mut out
                ),
                S_OK
            );
            let loaded = ComPtr::from_raw(out).unwrap();
            assert_eq!(pixel(&loaded), 0x0065_4321);
            // Preserve both the moniker and its last presentation without
            // a running source. This also exercises IDataObject::GetData.
            transfer_copy(&loaded.query_interface(&IID_DATA).unwrap(), 0x0065_4321);
            assert_eq!(invoke(loaded.as_ptr(), 10, &[]), S_FALSE);
            assert_eq!(
                invoke(loaded.as_ptr(), 11, &[addr_of_mut!(out) as u64]),
                E_FAIL
            );
            assert!(out.is_null());
        }
    }

    unsafe extern "win64" fn lock_container(
        this: *mut ComObj<Mutex<Vec<BOOL>>>,
        on: BOOL,
    ) -> HRESULT {
        (*this).inner.lock().unwrap().push(on);
        S_OK
    }

    unsafe extern "win64" fn get_container(this: *mut ComObj<ComPtr>, out: Output) -> HRESULT {
        out.write_unaligned((*this).inner.clone().into_raw());
        S_OK
    }

    #[test]
    fn linked_relative_moniker_follows_document_and_falls_back_to_running_absolute() {
        unsafe {
            let _init = Init::new();
            let mut out = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut out), S_OK);
            let table = ComPtr::from_raw(out).unwrap();
            let old_doc = file(&to_wide_z(r"C:\link-source\doc.ole"));
            let new_doc = file(&to_wide_z(r"C:\link-target\doc.ole"));
            let original = file(&to_wide_z(r"C:\link-source\data.ole"));
            let moved = file(&to_wide_z(r"C:\link-target\data.ole"));
            assert_eq!(
                ole32::CreateDataCache(null_mut(), &CLSID_DIB, &IID_CACHE2, &mut out),
                S_OK
            );
            let cache = ComPtr::from_raw(out).unwrap();
            let mut registration = 0u32;
            assert_eq!(
                invoke(
                    table.as_ptr(),
                    3,
                    &[
                        1,
                        cache.as_usize() as u64,
                        original.as_usize() as u64,
                        addr_of_mut!(registration) as u64,
                    ]
                ),
                S_OK
            );

            type Calls = Mutex<Vec<BOOL>>;
            let methods = register_vtable([
                0,
                com_add_ref::<Calls> as *const () as usize,
                com_release::<Calls> as *const () as usize,
                0,
                0,
                lock_container as *const () as usize,
            ]);
            let container: *mut ComObj<Calls> =
                ComObj::new(methods.as_ptr(), Mutex::new(Vec::new()));
            let calls = ComPtr::from_raw(container.cast()).unwrap();
            let methods = register_vtable([
                transfer_query as *const () as usize,
                com_add_ref::<ComPtr> as *const () as usize,
                com_release::<ComPtr> as *const () as usize,
                0,
                0,
                get_container as *const () as usize,
            ]);
            let site = ComObj::new(methods.as_ptr(), calls.clone());
            let link = new_link().unwrap();
            let ole = link.query_interface(&IID_OBJECT).unwrap();
            assert_eq!(invoke(ole.as_ptr(), 3, &[site as u64]), S_OK);
            assert_eq!(ComObj::release(site), 1);
            assert_eq!(
                invoke(ole.as_ptr(), 7, &[1, old_doc.as_usize() as u64]),
                S_OK
            );
            assert_eq!(
                invoke(
                    link.as_ptr(),
                    5,
                    &[original.as_usize() as u64, &CLSID_DIB as *const Guid as u64,]
                ),
                S_OK
            );
            let persist = link.query_interface(&IID_PERSIST_STORAGE).unwrap();
            let stg = storage();
            assert_eq!(invoke(persist.as_ptr(), 5, &[stg.as_usize() as u64]), S_OK);
            assert_eq!(
                invoke(persist.as_ptr(), 7, &[stg.as_usize() as u64, 1]),
                S_OK
            );
            assert_eq!(invoke(persist.as_ptr(), 8, &[0]), S_OK);
            let bytes = read_stream(stg.as_ptr(), OLE_STREAM).unwrap().unwrap();
            let header = Header::decode(&bytes).unwrap();
            assert!(header.source.relative.is_some());
            assert_eq!(
                invoke(ole.as_ptr(), 7, &[1, new_doc.as_usize() as u64]),
                S_OK
            );
            let resolved = call_object(&link, 6, &[]).unwrap();
            assert_eq!(
                invoke(resolved.as_ptr(), 13, &[moved.as_usize() as u64]),
                S_OK
            );

            // The document moved alone. Only the original source is in
            // the ROT. BindIfRunning must not activate the missing sibling.
            assert_eq!(invoke(link.as_ptr(), 10, &[]), S_OK);
            assert_eq!(*(*container).inner.lock().unwrap(), [1]);
            let bound = call_object(&link, 11, &[]).unwrap();
            assert_eq!(
                bound.as_ptr(),
                cache.query_interface(&IID_UNKNOWN).unwrap().as_ptr()
            );
            assert_eq!(invoke(link.as_ptr(), 12, &[]), S_OK);
            assert_eq!(*(*container).inner.lock().unwrap(), [1, 0]);
            assert_eq!(invoke(table.as_ptr(), 4, &[registration as u64]), S_OK);
        }
    }

    #[test]
    fn linked_source_advice_tracks_rename_and_invalidates_delayed_callbacks() {
        unsafe {
            let _init = Init::new();
            let original = file(&to_wide_z(r"C:\link-events\source.ole"));
            let renamed = file(&to_wide_z(r"C:\link-events\renamed.ole"));
            let source = new_link().unwrap();
            let mut out = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut out), S_OK);
            let table = ComPtr::from_raw(out).unwrap();
            let mut registration = 0u32;
            assert_eq!(
                invoke(
                    table.as_ptr(),
                    3,
                    &[
                        1,
                        source.as_usize() as u64,
                        original.as_usize() as u64,
                        addr_of_mut!(registration) as u64,
                    ]
                ),
                S_OK
            );
            let link = new_link().unwrap();
            assert_eq!(invoke(link.as_ptr(), 3, &[OLEUPDATE_ONCALL as u64]), S_OK);
            assert_eq!(
                invoke(
                    link.as_ptr(),
                    5,
                    &[
                        original.as_usize() as u64,
                        &CLSID_LINK as *const Guid as u64,
                    ]
                ),
                S_OK
            );
            assert_eq!(invoke(link.as_ptr(), 10, &[]), S_OK);
            let (cookie, listener) = {
                let owner = pin(link.as_ptr().cast());
                let bound = owner.connected().unwrap();
                bound.subscription.get().unwrap().clone()
            };
            let object = source.query_interface(&IID_OBJECT).unwrap();
            assert_eq!(
                invoke(object.as_ptr(), 7, &[3, renamed.as_usize() as u64]),
                S_OK
            );
            let resolved = call_object(&link, 6, &[]).unwrap();
            assert_eq!(
                invoke(resolved.as_ptr(), 13, &[renamed.as_usize() as u64]),
                S_OK
            );
            assert_eq!(
                call_object(&link, 11, &[]).unwrap().as_ptr(),
                source.as_ptr()
            );

            // Deliver close through the actual IOleAdviseHolder. Its source
            // registration is revoked during the callback itself.
            let server = pin(source.as_ptr().cast());
            assert_eq!(invoke(server.notices.as_ptr(), 8, &[]), S_OK);
            assert!(invoke(object.as_ptr(), 20, &[cookie as u64]) < 0);
            assert_eq!(
                invoke(link.as_ptr(), 11, &[addr_of_mut!(out) as u64]),
                E_FAIL
            );
            assert!(out.is_null());
            // A caller retaining the old sink cannot revive the source.
            invoke(listener.as_ptr(), 5, &[original.as_usize() as u64]);
            let resolved = call_object(&link, 6, &[]).unwrap();
            assert_eq!(
                invoke(resolved.as_ptr(), 13, &[renamed.as_usize() as u64]),
                S_OK
            );
            assert_eq!(com_call_release(link.into_raw()), 0);
            invoke(listener.as_ptr(), 7, &[]);
            assert_eq!(invoke(table.as_ptr(), 4, &[registration as u64]), S_OK);
        }
    }

    #[test]
    fn linked_persistence_preserves_changes_during_save_and_validates_storage_modes() {
        unsafe {
            let _init = Init::new();
            let mk = file(&to_wide_z(r"C:\link-local\unbound.ole"));
            let link = new_link().unwrap();
            let persist = link.query_interface(&IID_PERSIST_STORAGE).unwrap();
            let p = persist.as_ptr();
            assert_eq!(
                invoke(
                    link.as_ptr(),
                    5,
                    &[mk.as_usize() as u64, &CLSID_DIB as *const Guid as u64,]
                ),
                S_OK
            );
            let current = storage();
            let copy = storage();
            assert_eq!(invoke(p, 8, &[0]), ole32::E_UNEXPECTED);
            assert_eq!(invoke(p, 5, &[current.as_usize() as u64]), S_OK);
            assert_eq!(
                invoke(p, 5, &[copy.as_usize() as u64]),
                CO_E_ALREADYINITIALIZED
            );
            assert_eq!(
                invoke(p, 6, &[copy.as_usize() as u64]),
                CO_E_ALREADYINITIALIZED
            );
            let mut class = INVALID;
            assert_eq!(coml2::ReadClassStg(copy.as_ptr(), &mut class), S_OK);
            assert!(class == Guid::ZERO);

            assert_eq!(invoke(p, 7, &[current.as_usize() as u64, 1]), S_OK);
            assert_eq!(
                invoke(p, 7, &[copy.as_usize() as u64, 0]),
                ole32::E_UNEXPECTED
            );
            assert_eq!(invoke(link.as_ptr(), 3, &[OLEUPDATE_ONCALL as u64]), S_OK);
            assert_eq!(invoke(p, 8, &[0]), S_OK);
            assert_eq!(invoke(p, 4, &[]), S_OK);

            // Save a Copy leaves the original dirty. Save As followed by
            // HandsOffStorage must adopt the replacement before writing again.
            assert_eq!(invoke(p, 7, &[copy.as_usize() as u64, 0]), S_OK);
            assert_eq!(invoke(p, 8, &[0]), S_OK);
            assert_eq!(invoke(p, 4, &[]), S_OK);
            assert_eq!(invoke(p, 7, &[copy.as_usize() as u64, 0]), S_OK);
            assert_eq!(invoke(p, 9, &[]), S_OK);
            assert_eq!(invoke(p, 8, &[0]), E_INVALIDARG);
            assert_eq!(invoke(p, 8, &[copy.as_usize() as u64]), S_OK);
            assert_eq!(invoke(p, 4, &[]), S_FALSE);
            assert_eq!(invoke(p, 8, &[0]), ole32::E_UNEXPECTED);
            for (stg, option) in [(&current, OLEUPDATE_ALWAYS), (&copy, OLEUPDATE_ONCALL)] {
                let bytes = read_stream(stg.as_ptr(), OLE_STREAM).unwrap().unwrap();
                assert_eq!(Header::decode(&bytes).unwrap().options, option);
            }
        }
    }

    unsafe extern "win64" fn unknown_class(
        _this: *mut ComObj<AtomicU32>,
        out: *mut Guid,
    ) -> HRESULT {
        out.write_unaligned(INVALID);
        S_OK
    }

    unsafe extern "win64" fn unexpected_save(
        this: *mut ComObj<AtomicU32>,
        _stream: Object,
        _clear: BOOL,
    ) -> HRESULT {
        (*this).inner.fetch_add(1, Ordering::Relaxed);
        E_FAIL
    }

    #[test]
    fn linked_custom_moniker_cannot_publish_an_unreadable_packet() {
        unsafe {
            let methods = register_vtable([
                0,
                com_add_ref::<AtomicU32> as *const () as usize,
                com_release::<AtomicU32> as *const () as usize,
                unknown_class as *const () as usize,
                0,
                0,
                unexpected_save as *const () as usize,
            ]);
            let object = ComObj::new(methods.as_ptr(), AtomicU32::new(0));
            let moniker = ComPtr::from_raw(object.cast()).unwrap();
            assert!(matches!(save_moniker(&moniker), Err(OLE_E_CANT_GETMONIKER)));
            assert_eq!((*object).inner.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn linked_unsupported_remote_path_leaves_destination_unmodified() {
        unsafe {
            let _init = Init::new();
            let stg = storage();
            let mut out = stg.as_ptr();
            let remote = to_wide_z(r"\\server\share\source.dat");
            assert_eq!(
                OleCreateLinkToFile(
                    remote.as_ptr(),
                    &IID_LINK,
                    0,
                    std::ptr::null(),
                    null_mut(),
                    stg.as_ptr(),
                    &mut out,
                ),
                0x8003_0002u32 as HRESULT
            );
            assert!(out.is_null());
            let mut class = INVALID;
            assert_eq!(coml2::ReadClassStg(stg.as_ptr(), &mut class), S_OK);
            assert!(class == Guid::ZERO);
            assert!(read_stream(stg.as_ptr(), OLE_STREAM).unwrap().is_none());
        }
    }

    unsafe extern "win64" fn transfer_query(
        this: *mut ComObj<ComPtr>,
        iid: *const Guid,
        out: Output,
    ) -> HRESULT {
        crate::com::qi_helper(this, iid, out, &[IID_DATA])
    }

    unsafe extern "win64" fn get_link(
        this: *mut ComObj<ComPtr>,
        request: *const FormatEtc,
        out: *mut Medium,
    ) -> HRESULT {
        let fmt = request.read_unaligned();
        if (fmt.cf, fmt.tymed) != link_formats()[0] || fmt.aspect != 1 || fmt.index != -1 {
            return 0x8004_0064u32 as HRESULT;
        }
        out.write_unaligned(Medium {
            tymed: 4,
            data: (*this).inner.clone().into_raw(),
            release: null_mut(),
        });
        S_OK
    }

    #[test]
    fn linked_transfer_preserves_stream_position_and_rejects_bad_requests() {
        unsafe {
            let _init = Init::new();
            let mk = file(&to_wide_z(r"C:\ole-transfer-source-02.bin"));
            let stream = new_stream().unwrap();
            write_exact(&stream, &save_moniker(&mk).unwrap()).unwrap();
            write_exact(&stream, &CLSID_DIB.to_bytes()).unwrap();
            let end = seek(&stream, 1).unwrap();
            let table = register_vtable([
                transfer_query as *const () as usize,
                com_add_ref::<ComPtr> as *const () as usize,
                com_release::<ComPtr> as *const () as usize,
                get_link as *const () as usize,
            ]);
            let data = ComObj::new(table.as_ptr(), stream.clone());
            let create: unsafe extern "win64" fn(
                Object,
                *const Guid,
                u32,
                *const c_void,
                Object,
                Object,
                Output,
            ) -> HRESULT = OleCreateLinkFromData;
            assert_eq!(
                crate::lookup("ole32.dll", "OleCreateLinkFromData"),
                Some(create as *const ())
            );
            let mut out = null_mut();
            let stg = storage();
            let call = |render, o| {
                create(
                    data.cast(),
                    &IID_LINK,
                    render,
                    std::ptr::null(),
                    null_mut(),
                    stg.as_ptr(),
                    o,
                )
            };
            assert_eq!(call(0, null_mut()), E_INVALIDARG);
            assert_eq!(call(2, &mut out), E_INVALIDARG);
            assert_eq!(call(22, &mut out), E_INVALIDARG);
            assert_eq!(call(0, &mut out), S_OK);
            let link = ComPtr::from_raw(out).unwrap();
            assert_eq!(ComObj::release(data), 0);
            assert_eq!(seek(&stream, 1), Ok(end));
            let returned = call_object(&link, 6, &[]).unwrap();
            assert_eq!(invoke(returned.as_ptr(), 13, &[mk.as_usize() as u64]), S_OK);
            assert_eq!(invoke(link.as_ptr(), 10, &[]), S_FALSE);
            assert_eq!(
                invoke(link.as_ptr(), 11, &[addr_of_mut!(out) as u64]),
                E_FAIL
            );
            let object = link.query_interface(&IID_OBJECT).unwrap();
            let mut class = Guid::ZERO;
            assert_eq!(
                invoke(object.as_ptr(), 15, &[addr_of_mut!(class) as u64]),
                S_OK
            );
            assert!(class == CLSID_DIB);
            // GetDataHere leaves ownership with the stream's caller.
            // SetData reads the stream from the beginning, restores its
            // original cursor, and takes a reference only on fRelease.
            let offered = link.query_interface(&IID_DATA).unwrap();
            let recipient = new_link().unwrap();
            let receiving = recipient.query_interface(&IID_DATA).unwrap();
            let (cf, tymed) = link_formats()[0];
            let format = FormatEtc {
                cf,
                tymed,
                aspect: 1,
                index: -1,
                ptd: null_mut(),
            };
            let output = new_stream().unwrap();
            let mut medium = Medium {
                tymed: 1,
                data: output.as_ptr(),
                release: null_mut(),
            };
            let args = [addr_of!(format) as u64, addr_of_mut!(medium) as u64];
            assert_eq!(invoke(offered.as_ptr(), 4, &args), DV_E_TYMED);
            assert_eq!(seek(&output, 1), Ok(0));
            medium.tymed = tymed;
            let args = [addr_of!(format) as u64, addr_of_mut!(medium) as u64];
            assert_eq!(invoke(offered.as_ptr(), 4, &args), S_OK);
            assert_eq!((medium.tymed, medium.data), (tymed, output.as_ptr()));
            assert_eq!(seek(&output, 1), Ok(end));
            assert_eq!(invoke(receiving.as_ptr(), 7, &[args[0], args[1], 0]), S_OK);
            assert_eq!(seek(&output, 1), Ok(end));
            let assigned = call_object(&recipient, 6, &[]).unwrap();
            assert_eq!(invoke(assigned.as_ptr(), 13, &[mk.as_usize() as u64]), S_OK);
            medium.data = output.clone().into_raw();
            assert_eq!(
                invoke(
                    receiving.as_ptr(),
                    7,
                    &[args[0], addr_of_mut!(medium) as u64, 1]
                ),
                S_OK
            );
            assert_eq!(seek(&output, 1), Ok(end));
            assert_eq!(com_call_release(output.into_raw()), 0);
        }
    }
}
