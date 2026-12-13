//! OLE default handlers, adapted from Wine 12.0-rc2 dlls/ole32/
//! defaulthandler.c and tests/{defaulthandler,ole2}.c, LGPL-2.1-or-later.
//! Copyright 1999 Francis Beaudet, 2000 Abey George, 2005 Robert Shearman,
//! 2008 Huw Davies and 2017 Dmitry Timoshkov.
//!
//! The local handler embeds a real aggregated data cache. It can load, save
//! and present cached data without an installed class server. Running methods
//! require an actual registered class or an explicit in-process class factory.

use super::advisory::{method, writable};
use super::clipboard::{FormatEtc, Medium};
use super::ole_storage::{read_exact, storage_stream};
use super::{
    CoCreateInstance, CreateDataAdviseHolder, CreateDataCache, CreateOleAdviseHolder,
    OleRegEnumVerbs, OleRegGetMiscStatus, OleRegGetUserType, CLASS_E_NOAGGREGATION,
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, E_UNEXPECTED, IID_IRUNNABLE_OBJECT,
};
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, ComObj, ComPtr, Guid,
    IID_IPersist as IID_PERSIST, IID_IUnknown as IID_UNKNOWN,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::{
    instance::{owned, query_owned},
    interface,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT,
    S_FALSE, S_OK, TRUE,
};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

const IID_OBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");
const IID_DATA: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_PERSIST_STORAGE: Guid = guid("0000010a-0000-0000-c000-000000000046");
const IID_CACHE: Guid = guid("0000011e-0000-0000-c000-000000000046");
const IID_CACHE2: Guid = guid("00000128-0000-0000-c000-000000000046");
const IID_CONTROL: Guid = guid("00000129-0000-0000-c000-000000000046");
const IID_VIEW: Guid = guid("0000010d-0000-0000-c000-000000000046");
const IID_VIEW2: Guid = guid("00000127-0000-0000-c000-000000000046");
const IID_ADVISE: Guid = guid("0000010f-0000-0000-c000-000000000046");

const OLE_S_USEREG: HRESULT = 0x0004_0000;
const OLE_E_NOCONNECTION: HRESULT = 0x8004_0004u32 as i32;
const OLE_E_NOTRUNNING: HRESULT = 0x8004_0005u32 as i32;
const DV_E_CLIPFORMAT: HRESULT = 0x8004_006au32 as i32;
const CO_E_ALREADYINITIALIZED: HRESULT = 0x8004_01f1u32 as i32;
const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const INPROC_SERVER: u32 = 1;
const DELAYCREATE: u32 = 0x10000;
const OLE: &str = "\u{1}Ole";
const VERSION: u32 = 0x0200_0001;

type Object = *mut c_void;
type Out = *mut Object;
type This = *mut Interface;

unsafe fn invoke(ptr: Object, slot: usize, args: &[u64]) -> HRESULT {
    if let Err(hr) = interface::method(ptr, slot) {
        return hr;
    }
    com_call_slot_raw(ptr, slot, args).map_or(E_NOTIMPL, |value| value as HRESULT)
}

unsafe fn checked_id(id: *const Guid) -> Option<Guid> {
    if id.is_null() || inaccessible(id as usize, std::mem::size_of::<Guid>(), false).is_some() {
        return None;
    }
    read_guid(id)
}

fn check(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

#[repr(C)]
struct Interface {
    vtbl: *const usize,
    owner: *mut Handler,
}

#[derive(Default)]
struct Events {
    ole: OnceLock<ComPtr>,
    data: OnceLock<ComPtr>,
}

impl Events {
    unsafe fn holder(&self, data: bool) -> Result<&ComPtr, HRESULT> {
        let cell = if data { &self.data } else { &self.ole };
        if let Some(holder) = cell.get() {
            return Ok(holder);
        }
        let mut ptr = null_mut();
        check(if data {
            CreateDataAdviseHolder(&mut ptr)
        } else {
            CreateOleAdviseHolder(&mut ptr)
        })?;
        let holder = ComPtr::from_raw(ptr).ok_or(E_OUTOFMEMORY)?;
        Ok(cell.get_or_init(|| holder))
    }

    unsafe fn notify(&self, source: Object, flags: u32) {
        if let Some(holder) = self.data.get() {
            invoke(holder.as_ptr(), 6, &[source as u64, 0, flags as u64]);
        }
    }
}

// The advice connection must not pin a handler that owns its own server.
// A server can retain this sink past Unadvise. Use weak links, and mark the
// session closed before notifying clients who may reenter IRunnableObject.
struct Listener {
    events: Weak<Events>,
    source: Weak<ComPtr>,
    closed: Arc<AtomicBool>,
}

type Sink = *mut ComObj<Listener>;

unsafe extern "win64" fn sink_query(this: Sink, iid: *const Guid, out: Out) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ADVISE])
}

unsafe extern "win64" fn data_changed(this: Sink, _fmt: *const FormatEtc, _medium: *const Medium) {
    let listener = &(*this).inner;
    if !listener.closed.load(Ordering::Acquire) {
        if let (Some(events), Some(source)) = (listener.events.upgrade(), listener.source.upgrade())
        {
            events.notify(source.as_ptr(), 0);
        }
    }
}

unsafe extern "win64" fn view_changed(this: Sink, _aspect: u32, _index: i32) {
    // The cache tracks its own views through IDataObject::DAdvise.
    data_changed(this, null(), null());
}

unsafe fn send_event(this: Sink, slot: usize, value: u64) {
    let listener = &(*this).inner;
    let already_closed = if slot == 8 {
        listener.closed.swap(true, Ordering::AcqRel)
    } else {
        listener.closed.load(Ordering::Acquire)
    };
    if already_closed {
        return;
    }
    if let Some(events) = listener.events.upgrade() {
        if slot == 8 {
            if let Some(source) = listener.source.upgrade() {
                events.notify(source.as_ptr(), 64); // ADVF_DATAONSTOP
            }
        }
        if let Some(holder) = events.ole.get() {
            invoke(holder.as_ptr(), slot, &[value]);
        }
    }
}

unsafe extern "win64" fn renamed(this: Sink, moniker: Object) {
    send_event(this, 6, moniker as u64);
}
unsafe extern "win64" fn saved(this: Sink) {
    send_event(this, 7, 0);
}
unsafe extern "win64" fn closed(this: Sink) {
    send_event(this, 8, 0);
}

struct Session {
    object: ComPtr,
    data: Arc<ComPtr>,
    persist: ComPtr,
    closed: Arc<AtomicBool>,
    cookie: Option<u32>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Some(cookie) = self.cookie {
            unsafe {
                invoke(self.object.as_ptr(), 20, &[cookie as u64]);
            }
        }
    }
}

#[derive(Default, Clone)]
struct Config {
    site: Option<Arc<ComPtr>>,
    names: (Vec<u16>, Vec<u16>),
    moniker: Option<(u32, Arc<ComPtr>)>,
    storage: Option<(usize, Arc<ComPtr>)>,
    contained: bool,
}

#[derive(Default)]
struct State {
    config: Config,
    session: Option<Arc<Session>>,
    starting: bool,
    locks: u32,
}

struct Handler {
    inner: Interface,
    object: Interface,
    data: Interface,
    persist: Interface,
    runnable: Interface,
    refs: AtomicU32,
    outer: Object,
    class: Guid,
    inproc: bool,
    factory: Option<ComPtr>,
    cache: OnceLock<ComPtr>,
    events: Arc<Events>,
    state: Mutex<State>,
}

unsafe fn owner<'a>(this: This) -> &'a Handler {
    &*addr_of!((*this).owner).read_unaligned()
}

impl Handler {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn identity(&self) -> Object {
        if self.outer.is_null() {
            addr_of!(self.inner).cast_mut().cast()
        } else {
            self.outer
        }
    }

    unsafe fn cache_call(&self, iid: &Guid, slot: usize, args: &[u64]) -> HRESULT {
        let Some(cache) = self.cache.get() else {
            return E_UNEXPECTED;
        };
        match cache.query_interface(iid) {
            Ok(iface) => invoke(iface.as_ptr(), slot, args),
            Err(hr) => hr,
        }
    }

    // Snapshots retain delegates without calling guest AddRef under a lock.
    // A nested OnClose marks a session stale. Release it outside the mutex,
    // after every in-flight call has dropped its own snapshot.
    unsafe fn current(&self) -> Option<Arc<Session>> {
        let mut state = self.lock();
        let session = state.session.as_ref()?;
        if !session.closed.load(Ordering::Acquire) {
            return Some(session.clone());
        }
        let stale = state.session.take();
        drop(state);
        self.cache_call(&IID_CONTROL, 4, &[]);
        drop(stale);
        None
    }

    unsafe fn stop(&self, session: &Arc<Session>) {
        session.closed.store(true, Ordering::Release);
        let mut state = self.lock();
        if state
            .session
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, session))
        {
            let old = state.session.take();
            drop(state);
            self.cache_call(&IID_CONTROL, 4, &[]);
            drop(old);
        }
    }

    unsafe fn call(&self, slot: usize, args: &[u64]) -> HRESULT {
        let Some(session) = self.current() else {
            return OLE_E_NOTRUNNING;
        };
        invoke(session.object.as_ptr(), slot, args)
    }
}

unsafe extern "win64" fn inner_add(this: This) -> u32 {
    owner(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn inner_release(this: This) -> u32 {
    let ptr = addr_of!((*this).owner).read_unaligned();
    let remaining = (*ptr).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        // No aggregated cache QueryInterface here. In aggregation the outer
        // unknown may itself be in its final Release.
        drop(Box::from_raw(ptr));
    }
    remaining
}

unsafe extern "win64" fn inner_query(this: This, iid: *const Guid, out: Out) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let Some(id) = checked_id(iid) else {
        return E_INVALIDARG;
    };
    let handler = owner(this);
    let selected = match id {
        IID_UNKNOWN => &handler.inner,
        IID_OBJECT => &handler.object,
        IID_DATA => &handler.data,
        IID_PERSIST | IID_PERSIST_STORAGE => &handler.persist,
        IID_IRUNNABLE_OBJECT => &handler.runnable,
        IID_CACHE | IID_CACHE2 | IID_VIEW | IID_VIEW2 => {
            let Some(cache) = handler.cache.get() else {
                return E_UNEXPECTED;
            };
            return com_call_qi(cache.as_ptr(), &id, out);
        }
        _ => {
            if handler.inproc {
                if let Some(session) = handler.current() {
                    return com_call_qi(session.object.as_ptr(), &id, out);
                }
            }
            return E_NOINTERFACE;
        }
    };
    let result = (selected as *const Interface).cast_mut().cast();
    com_call_add_ref(result);
    out.write_unaligned(result);
    S_OK
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: Out) -> HRESULT {
    com_call_qi(owner(this).identity(), iid, out)
}
unsafe extern "win64" fn add(this: This) -> u32 {
    com_call_add_ref(owner(this).identity())
}
unsafe extern "win64" fn release(this: This) -> u32 {
    com_call_release(owner(this).identity())
}

fn wide_ptr(name: &[u16]) -> *const u16 {
    if name.is_empty() {
        null()
    } else {
        name.as_ptr()
    }
}

impl Handler {
    unsafe fn create_server(&self) -> Result<ComPtr, HRESULT> {
        let mut ptr = null_mut();
        let hr = if let Some(factory) = self.factory.as_ref().filter(|_| self.inproc) {
            invoke(
                factory.as_ptr(),
                3,
                &[
                    0,
                    &IID_OBJECT as *const Guid as u64,
                    addr_of_mut!(ptr) as u64,
                ],
            )
        } else {
            CoCreateInstance(
                self.class.to_bytes().as_ptr(),
                null_mut(),
                if self.inproc {
                    CLSCTX_INPROC_SERVER
                } else {
                    CLSCTX_LOCAL_SERVER
                },
                IID_OBJECT.to_bytes().as_ptr(),
                &mut ptr,
            )
        };
        let server = owned(hr, ptr)?;
        if ptr == self.identity() || ptr == addr_of!(self.object).cast_mut().cast() {
            return Err(E_UNEXPECTED);
        }
        Ok(server)
    }

    unsafe fn connect(&self, config: Config, immediate: bool) -> Result<Arc<Session>, HRESULT> {
        let object = self.create_server()?;
        let persist = query_owned(&object, &IID_PERSIST_STORAGE)?;
        let data = Arc::new(query_owned(&object, &IID_DATA)?);
        let mut session = Session {
            object,
            persist,
            data,
            closed: Arc::new(AtomicBool::new(false)),
            cookie: None,
        };
        // The immediately embedded server is already attached to its host.
        // Run of a delayed or registered server must restore the saved state
        // and establish an independent advisory connection.
        if !immediate {
            static SINK: OnceLock<[usize; 8]> = OnceLock::new();
            let vtbl = register_vtable_once(&SINK, || {
                [
                    sink_query as *const () as usize,
                    com_add_ref::<Listener> as *const () as usize,
                    com_release::<Listener> as *const () as usize,
                    data_changed as *const () as usize,
                    view_changed as *const () as usize,
                    renamed as *const () as usize,
                    saved as *const () as usize,
                    closed as *const () as usize,
                ]
            });
            let listener = ComObj::new(
                vtbl,
                Listener {
                    events: Arc::downgrade(&self.events),
                    source: Arc::downgrade(&session.data),
                    closed: session.closed.clone(),
                },
            );
            let sink = ComPtr::from_raw(listener.cast()).ok_or(E_OUTOFMEMORY)?;
            let mut cookie = 0u32;
            let ole = session.object.as_ptr();
            check(invoke(
                ole,
                19,
                &[sink.as_ptr() as u64, addr_of_mut!(cookie) as u64],
            ))?;
            session.cookie = Some(cookie);
            if let Some(site) = config.site {
                check(invoke(ole, 3, &[site.as_ptr() as u64]))?;
            }
            if let Some((slot, storage)) = config.storage {
                check(invoke(
                    session.persist.as_ptr(),
                    slot,
                    &[storage.as_ptr() as u64],
                ))?;
            }
            if !config.names.0.is_empty() {
                check(invoke(
                    ole,
                    5,
                    &[
                        wide_ptr(&config.names.0) as u64,
                        wide_ptr(&config.names.1) as u64,
                    ],
                ))?;
            }
            if let Some((which, moniker)) = config.moniker {
                check(invoke(ole, 7, &[which as u64, moniker.as_ptr() as u64]))?;
            }
            if config.contained {
                check(super::OleSetContainedObject(ole, TRUE))?;
            }
            if session.closed.load(Ordering::Acquire) {
                return Err(OLE_E_NOTRUNNING);
            }
            check(self.cache_call(&IID_CONTROL, 3, &[session.data.as_ptr() as u64]))?;
            if session.closed.load(Ordering::Acquire) {
                self.cache_call(&IID_CONTROL, 4, &[]);
                return Err(OLE_E_NOTRUNNING);
            }
        }
        Ok(Arc::new(session))
    }

    unsafe fn start(&self, immediate: bool) -> HRESULT {
        if self.current().is_some() {
            return S_OK;
        }
        let config = {
            let mut state = self.lock();
            if state.starting || state.session.is_some() {
                return E_UNEXPECTED;
            }
            state.starting = true;
            state.config.clone()
        };
        let result = self.connect(config, immediate);
        let mut state = self.lock();
        state.starting = false;
        match result {
            Ok(session) => {
                state.session = Some(session);
                S_OK
            }
            Err(hr) => hr,
        }
    }
}

// IRunnableObject
unsafe extern "win64" fn running_class(this: This, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(owner(this).class);
    S_OK
}

unsafe extern "win64" fn run(this: This, _context: Object) -> HRESULT {
    owner(this).start(false)
}

unsafe extern "win64" fn is_running(this: This) -> BOOL {
    if owner(this).current().is_some() {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn lock_running(this: This, lock: BOOL, last_closes: BOOL) -> HRESULT {
    let handler = owner(this);
    if lock != FALSE {
        let mut state = handler.lock();
        let Some(next) = state.locks.checked_add(1) else {
            return E_FAIL;
        };
        state.locks = next;
        drop(state);
        add(this);
        return S_OK;
    }
    let close = {
        let mut state = handler.lock();
        if state.locks == 0 {
            return E_UNEXPECTED;
        }
        state.locks -= 1;
        state.locks == 0 && last_closes != FALSE
    };
    let hr = if close { close_object(this, 0) } else { S_OK };
    release(this);
    hr
}

unsafe extern "win64" fn contained(this: This, contained: BOOL) -> HRESULT {
    let handler = owner(this);
    if let Some(session) = handler.current() {
        let hr = super::OleSetContainedObject(session.object.as_ptr(), contained);
        if hr < 0 {
            return hr;
        }
    }
    handler.lock().config.contained = contained != FALSE;
    S_OK
}

// IOleObject
unsafe extern "win64" fn set_site(this: This, ptr: Object) -> HRESULT {
    if !ptr.is_null() && (method(ptr, 1).is_none() || method(ptr, 2).is_none()) {
        return E_INVALIDARG;
    }
    let handler = owner(this);
    let site = ComPtr::retain(ptr).map(Arc::new);
    let hr = handler
        .current()
        .map_or(S_OK, |s| invoke(s.object.as_ptr(), 3, &[ptr as u64]));
    let previous = std::mem::replace(&mut handler.lock().config.site, site);
    drop(previous);
    hr
}

unsafe extern "win64" fn get_site(this: This, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let site = owner(this).lock().config.site.clone();
    let result = site.map_or(null_mut(), |site| site.as_ref().clone().into_raw());
    out.write_unaligned(result);
    S_OK
}

unsafe fn read_name(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    super::registry::checked_filename(ptr).map_err(|_| E_INVALIDARG)
}

unsafe extern "win64" fn set_names(this: This, app: *const u16, object: *const u16) -> HRESULT {
    let handler = owner(this);
    let (Ok(app_name), Ok(object_name)) = (read_name(app), read_name(object)) else {
        return E_INVALIDARG;
    };
    if let Some(session) = handler.current() {
        let hr = invoke(
            session.object.as_ptr(),
            5,
            &[wide_ptr(&app_name) as u64, wide_ptr(&object_name) as u64],
        );
        if hr < 0 {
            return hr;
        }
    }
    handler.lock().config.names = (app_name, object_name);
    S_OK
}

unsafe extern "win64" fn close_object(this: This, option: u32) -> HRESULT {
    let handler = owner(this);
    let Some(session) = handler.current() else {
        return S_OK;
    };
    let hr = invoke(session.object.as_ptr(), 6, &[option as u64]);
    handler.stop(&session);
    hr
}

unsafe extern "win64" fn set_moniker(this: This, which: u32, moniker: Object) -> HRESULT {
    let handler = owner(this);
    if !moniker.is_null() && (method(moniker, 1).is_none() || method(moniker, 2).is_none()) {
        return E_INVALIDARG;
    }
    let value = ComPtr::retain(moniker).map(|mk| (which, Arc::new(mk)));
    if let Some(session) = handler.current() {
        let hr = invoke(session.object.as_ptr(), 7, &[which as u64, moniker as u64]);
        if hr < 0 {
            return hr;
        }
    }
    let previous = std::mem::replace(&mut handler.lock().config.moniker, value);
    drop(previous);
    S_OK
}

unsafe extern "win64" fn get_moniker(this: This, assign: u32, which: u32, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let handler = owner(this);
    let args = [assign as u64, which as u64, out as u64];
    if let Some(session) = handler.current() {
        return invoke(session.object.as_ptr(), 8, &args);
    }
    let site = handler.lock().config.site.clone();
    site.map_or(E_FAIL, |site| invoke(site.as_ptr(), 4, &args))
}

unsafe extern "win64" fn init_from_data(
    this: This,
    data: Object,
    create: BOOL,
    reserved: u32,
) -> HRESULT {
    owner(this).call(9, &[data as u64, create as u32 as u64, reserved as u64])
}

unsafe extern "win64" fn clipboard_data(this: This, reserved: u32, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    owner(this).call(10, &[reserved as u64, out as u64])
}

unsafe extern "win64" fn do_verb(
    this: This,
    verb: i32,
    msg: Object,
    site: Object,
    index: i32,
    window: Object,
    rect: *const u8,
) -> HRESULT {
    let handler = owner(this);
    let hr = handler.start(false);
    if hr < 0 {
        return hr;
    }
    handler.call(
        11,
        &[
            verb as u32 as u64,
            msg as u64,
            site as u64,
            index as u32 as u64,
            window as u64,
            rect as u64,
        ],
    )
}

unsafe extern "win64" fn enum_verbs(this: This, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let handler = owner(this);
    if let Some(session) = handler.current() {
        let hr = invoke(session.object.as_ptr(), 12, &[out as u64]);
        if hr != OLE_S_USEREG {
            return hr;
        }
    }
    OleRegEnumVerbs(&handler.class, out)
}

unsafe extern "win64" fn update(this: This) -> HRESULT {
    let handler = owner(this);
    let hr = handler.start(false);
    if hr < 0 {
        return hr;
    }
    handler.call(13, &[])
}

unsafe extern "win64" fn up_to_date(this: This) -> HRESULT {
    owner(this).call(14, &[])
}

unsafe extern "win64" fn user_class(this: This, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    if let Some(session) = owner(this).current() {
        return invoke(session.object.as_ptr(), 15, &[out as u64]);
    }
    running_class(this, out)
}

unsafe extern "win64" fn user_type(this: This, form: u32, out: *mut *mut u16) -> HRESULT {
    let handler = owner(this);
    if let Some(session) = handler.current() {
        return invoke(session.object.as_ptr(), 16, &[form as u64, out as u64]);
    }
    OleRegGetUserType(&handler.class, form, out)
}

unsafe extern "win64" fn set_extent(this: This, aspect: u32, size: *const [i32; 2]) -> HRESULT {
    owner(this).call(17, &[aspect as u64, size as u64])
}

unsafe extern "win64" fn get_extent(this: This, aspect: u32, out: *mut [i32; 2]) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let handler = owner(this);
    if let Some(session) = handler.current() {
        return invoke(session.object.as_ptr(), 18, &[aspect as u64, out as u64]);
    }
    handler.cache_call(
        &IID_VIEW2,
        9,
        &[aspect as u64, u32::MAX as u64, 0, out as u64],
    )
}

unsafe extern "win64" fn advise(this: This, sink: Object, cookie: *mut u32) -> HRESULT {
    match owner(this).events.holder(false) {
        Ok(holder) => invoke(holder.as_ptr(), 3, &[sink as u64, cookie as u64]),
        Err(hr) => hr,
    }
}

unsafe fn remove_advise(holder: &OnceLock<ComPtr>, cookie: u32) -> HRESULT {
    holder.get().map_or(OLE_E_NOCONNECTION, |holder| {
        invoke(holder.as_ptr(), 4, &[cookie as u64])
    })
}

unsafe fn enum_advise(holder: &OnceLock<ComPtr>, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    holder
        .get()
        .map_or(S_OK, |holder| invoke(holder.as_ptr(), 5, &[out as u64]))
}

unsafe extern "win64" fn unadvise(this: This, cookie: u32) -> HRESULT {
    remove_advise(&owner(this).events.ole, cookie)
}

unsafe extern "win64" fn enum_ole_advise(this: This, out: Out) -> HRESULT {
    enum_advise(&owner(this).events.ole, out)
}

unsafe extern "win64" fn misc_status(this: This, aspect: u32, out: *mut u32) -> HRESULT {
    let handler = owner(this);
    if let Some(session) = handler.current() {
        return invoke(session.object.as_ptr(), 22, &[aspect as u64, out as u64]);
    }
    OleRegGetMiscStatus(&handler.class, aspect, out)
}

unsafe extern "win64" fn set_palette(this: This, palette: *const u8) -> HRESULT {
    owner(this).call(23, &[palette as u64])
}

// IDataObject. Use the cache first. A missing presentation can be supplied
// by the running server, which may synchronously close during GetData.
unsafe fn cached_data(this: This, slot: usize, args: &[u64]) -> HRESULT {
    let handler = owner(this);
    let hr = handler.cache_call(&IID_DATA, slot, args);
    if hr == S_OK || matches!(hr, E_INVALIDARG | E_POINTER) {
        return hr;
    }
    let Some(session) = handler.current() else {
        return OLE_E_NOTRUNNING;
    };
    let hr = invoke(session.data.as_ptr(), slot, args);
    if hr != S_OK && session.closed.load(Ordering::Acquire) {
        OLE_E_NOTRUNNING
    } else {
        hr
    }
}

unsafe extern "win64" fn get_data(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
) -> HRESULT {
    cached_data(this, 3, &[format as u64, medium as u64])
}
unsafe extern "win64" fn get_here(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
) -> HRESULT {
    cached_data(this, 4, &[format as u64, medium as u64])
}
unsafe extern "win64" fn query_data(this: This, format: *const FormatEtc) -> HRESULT {
    cached_data(this, 5, &[format as u64])
}

unsafe extern "win64" fn canonical_format(
    this: This,
    format: *const FormatEtc,
    out: *mut FormatEtc,
) -> HRESULT {
    let Some(session) = owner(this).current() else {
        return OLE_E_NOTRUNNING;
    };
    invoke(session.data.as_ptr(), 6, &[format as u64, out as u64])
}

unsafe extern "win64" fn set_data(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
    transfer: BOOL,
) -> HRESULT {
    let handler = owner(this);
    let hr = handler.cache_call(
        &IID_DATA,
        7,
        &[format as u64, medium as u64, transfer as u32 as u64],
    );
    if hr == S_OK {
        handler.events.notify(this.cast(), 0);
    }
    hr
}

unsafe extern "win64" fn enum_formats(this: This, direction: u32, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let handler = owner(this);
    let args = [direction as u64, out as u64];
    if let Some(session) = handler.current() {
        let hr = invoke(session.data.as_ptr(), 8, &args);
        if hr == OLE_S_USEREG {
            return super::OleRegEnumFormatEtc(&handler.class, direction, out);
        }
        if hr != E_NOTIMPL {
            return hr;
        }
    }
    // Prefer the class's DataFormats/GetSet registration. An unregistered
    // static object can still expose formats that its cache actually owns.
    let hr = super::OleRegEnumFormatEtc(&handler.class, direction, out);
    const REGDB_E_KEYMISSING: HRESULT = 0x8004_0152u32 as i32;
    if matches!(hr, super::REGDB_E_CLASSNOTREG | REGDB_E_KEYMISSING) {
        return handler.cache_call(&IID_DATA, 8, &args);
    }
    hr
}

unsafe extern "win64" fn data_advise(
    this: This,
    format: *const FormatEtc,
    flags: u32,
    sink: Object,
    cookie: *mut u32,
) -> HRESULT {
    match owner(this).events.holder(true) {
        Ok(holder) => invoke(
            holder.as_ptr(),
            3,
            &[
                this as u64,
                format as u64,
                flags as u64,
                sink as u64,
                cookie as u64,
            ],
        ),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn data_unadvise(this: This, cookie: u32) -> HRESULT {
    remove_advise(&owner(this).events.data, cookie)
}
unsafe extern "win64" fn enum_data_advise(this: This, out: Out) -> HRESULT {
    enum_advise(&owner(this).events.data, out)
}

// IPersistStorage
unsafe extern "win64" fn class_id(this: This, out: *mut Guid) -> HRESULT {
    let handler = owner(this);
    if let Some(session) = handler.current() {
        return invoke(session.persist.as_ptr(), 3, &[out as u64]);
    }
    handler.cache_call(&IID_PERSIST_STORAGE, 3, &[out as u64])
}

unsafe extern "win64" fn dirty(this: This) -> HRESULT {
    let handler = owner(this);
    let hr = handler.cache_call(&IID_PERSIST_STORAGE, 4, &[]);
    if hr == S_FALSE {
        if let Some(session) = handler.current() {
            return invoke(session.persist.as_ptr(), 4, &[]);
        }
    }
    hr
}

unsafe fn load_header(storage: Object) -> Result<(), HRESULT> {
    let stream = match storage_stream(storage, OLE, 0, false) {
        Ok(stream) => stream,
        Err(STG_E_FILENOTFOUND) => return super::ole_storage::create_ole_stream(storage, 0),
        Err(hr) => return Err(hr),
    };
    let mut header = [0u8; 20];
    match read_exact(&stream, &mut header) {
        Err(STG_E_READFAULT) => return Err(DV_E_CLIPFORMAT),
        result => result?,
    }
    if header[..4] != VERSION.to_le_bytes() {
        return Err(DV_E_CLIPFORMAT);
    }
    if header[4] & 1 != 0 || header[16..] != [0; 4] {
        log::warn!("ole32: embedded link monikers are unsupported by the local default handler");
        return Err(E_NOTIMPL);
    }
    Ok(())
}

unsafe fn persist_both(handler: &Handler, slot: usize, args: &[u64]) -> HRESULT {
    let hr = handler.cache_call(&IID_PERSIST_STORAGE, slot, args);
    if hr >= 0 {
        if let Some(session) = handler.current() {
            return invoke(session.persist.as_ptr(), slot, args);
        }
    }
    hr
}

unsafe fn attach_storage(this: This, storage: Object, slot: usize) -> HRESULT {
    let handler = owner(this);
    if method(storage, 1).is_none() || method(storage, 2).is_none() {
        return E_INVALIDARG;
    }
    if handler.lock().config.storage.is_some() {
        return CO_E_ALREADYINITIALIZED;
    }
    let prepared = if slot == 5 {
        super::ole_storage::create_ole_stream(storage, 0)
    } else {
        load_header(storage)
    };
    if let Err(hr) = prepared {
        return hr;
    }
    let hr = handler.cache_call(&IID_PERSIST_STORAGE, slot, &[storage as u64]);
    if hr < 0 {
        return hr;
    }
    if let Some(session) = handler.current() {
        let hr = invoke(session.persist.as_ptr(), slot, &[storage as u64]);
        if hr < 0 {
            handler.cache_call(&IID_PERSIST_STORAGE, 9, &[]);
            return hr;
        }
    }
    let Some(retained) = ComPtr::retain(storage) else {
        return E_INVALIDARG;
    };
    let old = handler
        .lock()
        .config
        .storage
        .replace((slot, Arc::new(retained)));
    drop(old);
    S_OK
}

unsafe extern "win64" fn init_new(this: This, storage: Object) -> HRESULT {
    attach_storage(this, storage, 5)
}
unsafe extern "win64" fn load(this: This, storage: Object) -> HRESULT {
    attach_storage(this, storage, 6)
}
unsafe extern "win64" fn save(this: This, storage: Object, same: BOOL) -> HRESULT {
    if storage.is_null() {
        return E_INVALIDARG;
    }
    persist_both(owner(this), 7, &[storage as u64, same as u32 as u64])
}
unsafe extern "win64" fn save_completed(this: This, storage: Object) -> HRESULT {
    if !storage.is_null() && (method(storage, 1).is_none() || method(storage, 2).is_none()) {
        return E_INVALIDARG;
    }
    let handler = owner(this);
    let hr = persist_both(handler, 8, &[storage as u64]);
    if hr >= 0 && !storage.is_null() {
        let Some(retained) = ComPtr::retain(storage) else {
            return E_INVALIDARG;
        };
        let old = handler
            .lock()
            .config
            .storage
            .replace((6, Arc::new(retained)));
        drop(old);
    }
    hr
}
unsafe extern "win64" fn hands_off(this: This) -> HRESULT {
    let handler = owner(this);
    let hr = persist_both(handler, 9, &[]);
    let old = handler.lock().config.storage.take();
    drop(old);
    hr
}

macro_rules! interface {
    ($($slot:ident),+) => {{
        static TABLE: OnceLock<[usize; [$(stringify!($slot)),+].len()]> = OnceLock::new();
        let vtbl = register_vtable_once(&TABLE, || [$($slot as *const () as usize),+]);
        Interface { vtbl, owner: null_mut() }
    }};
}

unsafe fn construct(
    class: Guid,
    outer: Object,
    flags: u32,
    factory: Object,
    iid: Guid,
    out: Out,
) -> HRESULT {
    let mut handler = Box::new(Handler {
        inner: interface!(inner_query, inner_add, inner_release),
        object: interface!(
            query,
            add,
            release,
            set_site,
            get_site,
            set_names,
            close_object,
            set_moniker,
            get_moniker,
            init_from_data,
            clipboard_data,
            do_verb,
            enum_verbs,
            update,
            up_to_date,
            user_class,
            user_type,
            set_extent,
            get_extent,
            advise,
            unadvise,
            enum_ole_advise,
            misc_status,
            set_palette
        ),
        data: interface!(
            query,
            add,
            release,
            get_data,
            get_here,
            query_data,
            canonical_format,
            set_data,
            enum_formats,
            data_advise,
            data_unadvise,
            enum_data_advise
        ),
        persist: interface!(
            query,
            add,
            release,
            class_id,
            dirty,
            init_new,
            load,
            save,
            save_completed,
            hands_off
        ),
        runnable: interface!(
            query,
            add,
            release,
            running_class,
            run,
            is_running,
            lock_running,
            contained
        ),
        refs: AtomicU32::new(1),
        outer,
        class,
        inproc: flags & INPROC_SERVER != 0,
        factory: ComPtr::retain(factory),
        cache: OnceLock::new(),
        events: Arc::new(Events::default()),
        state: Mutex::new(State::default()),
    });
    let ptr = addr_of_mut!(*handler);
    handler.inner.owner = ptr;
    handler.object.owner = ptr;
    handler.data.owner = ptr;
    handler.persist.owner = ptr;
    handler.runnable.owner = ptr;

    // The outer object gets one nondelegating unknown. Every public
    // interface, including those of the data cache, shares its identity.
    let ptr = Box::into_raw(handler);
    let inner = addr_of_mut!((*ptr).inner);
    let mut cache = null_mut();
    let mut hr = CreateDataCache((*ptr).identity(), &class, &IID_UNKNOWN, &mut cache);
    if hr >= 0 {
        if let Some(cache) = ComPtr::from_raw(cache) {
            let _ = (*ptr).cache.set(cache);
        } else {
            hr = E_OUTOFMEMORY;
        }
    }
    if hr >= 0 && flags == INPROC_SERVER {
        hr = (*ptr).start(true);
    }
    if hr >= 0 {
        hr = inner_query(inner, &iid, out);
    }
    inner_release(inner);
    hr
}

pub unsafe extern "win64" fn OleCreateEmbeddingHelper(
    class: *const Guid,
    outer: *mut c_void,
    flags: u32,
    factory: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let (Some(class), Some(iid)) = (checked_id(class), checked_id(iid)) else {
        return E_INVALIDARG;
    };
    if !outer.is_null() && iid != IID_UNKNOWN {
        return CLASS_E_NOAGGREGATION;
    }
    if flags & !(INPROC_SERVER | DELAYCREATE) != 0
        || (!outer.is_null() && (0..3).any(|slot| method(outer, slot).is_none()))
        || (!factory.is_null() && (1..=3).any(|slot| method(factory, slot).is_none()))
    {
        return E_INVALIDARG;
    }
    construct(class, outer, flags, factory, iid, out)
}

pub unsafe extern "win64" fn OleCreateDefaultHandler(
    class: *const Guid,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    OleCreateEmbeddingHelper(class, outer, 0, null_mut(), iid, out)
}

#[cfg(test)]
mod tests {
    use super::super::clipboard::{alloc_global, read_global};
    use super::super::ole_storage::{tests::storage, write_exact};
    use super::super::{
        OleIsRunning, OleLoad, OleLockRunning, OleRun, ReleaseStgMedium, TYMED_HGLOBAL,
    };
    use super::*;
    use crate::com::IID_IClassFactory;
    use crate::misc::coml2;

    const CLASS: Guid = guid("41107a3e-6648-4c4a-b106-1f78ebc24b73");
    const DIB: Guid = guid("00000316-0000-0000-c000-000000000046");
    const OLE_E_BLANK: HRESULT = 0x8004_0007u32 as i32;
    type Create = unsafe extern "win64" fn(*const Guid, Object, *const Guid, Out) -> HRESULT;
    type Embed =
        unsafe extern "win64" fn(*const Guid, Object, u32, Object, *const Guid, Out) -> HRESULT;

    unsafe fn create(id: &Guid, iid: &Guid) -> ComPtr {
        let mut object = null_mut();
        assert_eq!(
            OleCreateDefaultHandler(id, null_mut(), iid, &mut object),
            S_OK
        );
        ComPtr::from_raw(object).unwrap()
    }

    struct Factory {
        calls: AtomicU32,
        result: HRESULT,
    }

    unsafe extern "win64" fn factory_qi(
        this: *mut ComObj<Factory>,
        iid: *const Guid,
        out: Out,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn factory_create(
        this: *mut ComObj<Factory>,
        outer: Object,
        iid: *const Guid,
        out: Out,
    ) -> HRESULT {
        if !outer.is_null() || read_guid(iid) != Some(IID_OBJECT) {
            return E_INVALIDARG;
        }
        (*this).inner.calls.fetch_add(1, Ordering::Relaxed);
        let hr = (*this).inner.result;
        if hr < 0 {
            out.write_unaligned(null_mut());
            return hr;
        }
        OleCreateDefaultHandler(&CLASS, null_mut(), iid, out)
    }

    unsafe fn factory(result: HRESULT) -> *mut ComObj<Factory> {
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<Factory> as *const () as usize,
                com_release::<Factory> as *const () as usize,
                factory_create as *const () as usize,
                0,
            ]
        });
        ComObj::new(
            table,
            Factory {
                calls: AtomicU32::new(0),
                result,
            },
        )
    }

    #[test]
    fn handler_typed_registration_identity_site_and_aggregation() {
        unsafe {
            let declared: Create = OleCreateDefaultHandler;
            let addr = crate::lookup("ole32.dll", "OleCreateDefaultHandler").unwrap();
            assert_eq!(addr, declared as *const ());
            let create = std::mem::transmute::<*const (), Create>(addr);
            let mut bytes = [0x5au8; 26];
            let clsid = bytes.as_mut_ptr().add(1).cast::<Guid>();
            clsid.write_unaligned(CLASS);
            let out = bytes.as_mut_ptr().add(17).cast::<Object>();
            assert_eq!(create(clsid, null_mut(), &IID_OBJECT, out), S_OK);
            assert_eq!((bytes[0], bytes[25]), (0x5a, 0x5a));
            let obj = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let unknown = obj.query_interface(&IID_UNKNOWN).unwrap();
            for iid in [
                IID_OBJECT,
                IID_DATA,
                IID_PERSIST,
                IID_PERSIST_STORAGE,
                IID_IRUNNABLE_OBJECT,
                IID_CACHE,
                IID_CACHE2,
                IID_VIEW,
                IID_VIEW2,
            ] {
                let iface = obj.query_interface(&iid).unwrap();
                let id = iface.query_interface(&IID_UNKNOWN).unwrap();
                assert_eq!(id.as_ptr(), unknown.as_ptr());
            }
            assert_eq!(
                obj.query_interface(&IID_IClassFactory).unwrap_err(),
                E_NOINTERFACE
            );
            assert_eq!(OleIsRunning(obj.as_ptr()), FALSE);
            assert_eq!(invoke(obj.as_ptr(), 14, &[]), OLE_E_NOTRUNNING);
            assert_eq!(invoke(obj.as_ptr(), 20, &[1]), OLE_E_NOCONNECTION);
            assert_eq!(invoke(obj.as_ptr(), 21, &[out as u64]), S_OK);
            assert!(out.read_unaligned().is_null());
            assert_eq!(invoke(obj.as_ptr(), 15, &[clsid as u64]), S_OK);
            assert_eq!(clsid.read_unaligned(), CLASS);
            assert_eq!(invoke(obj.as_ptr(), 18, &[1, out as u64]), OLE_E_BLANK);
            let outer = factory(S_OK);
            assert_eq!(invoke(obj.as_ptr(), 3, &[outer as u64]), S_OK);
            assert_eq!(ComObj::ref_count(outer), 2);
            assert_eq!(invoke(obj.as_ptr(), 4, &[out as u64]), S_OK);
            assert_eq!(out.read_unaligned(), outer.cast());
            assert_eq!(com_call_release(out.read_unaligned()), 2);
            assert_eq!(invoke(obj.as_ptr(), 3, &[0]), S_OK);
            assert_eq!(ComObj::ref_count(outer), 1);

            assert_eq!(
                create(&CLASS, outer.cast(), &IID_OBJECT, out),
                CLASS_E_NOAGGREGATION
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(create(&CLASS, outer.cast(), &IID_UNKNOWN, out), S_OK);
            let inner = ComPtr::from_raw(out.read_unaligned()).unwrap();
            assert_ne!(inner.as_ptr(), outer.cast());
            for iid in [IID_OBJECT, IID_CACHE2, IID_VIEW2, IID_DATA] {
                let iface = inner.query_interface(&iid).unwrap();
                let id = iface.query_interface(&IID_UNKNOWN).unwrap();
                assert_eq!(id.as_ptr(), outer.cast());
                assert_eq!(ComObj::ref_count(outer), 3);
            }
            assert_eq!(ComObj::ref_count(outer), 1);
            assert_eq!(com_call_release(inner.into_raw()), 0);
            assert_eq!(com_call_release(outer.cast()), 0);
            let invalid = std::ptr::dangling::<Guid>();
            assert_eq!(create(invalid, null_mut(), &IID_UNKNOWN, out), E_INVALIDARG);
            assert_eq!(create(&CLASS, null_mut(), invalid, out), E_INVALIDARG);
            assert_eq!(invoke(obj.as_ptr(), 5, &[invalid as u64, 0]), E_INVALIDARG);
            assert_eq!(invoke(obj.as_ptr(), 5, &[0, invalid as u64]), E_INVALIDARG);
            assert_eq!(create(null(), null_mut(), &IID_UNKNOWN, out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                create(&CLASS, null_mut(), &IID_UNKNOWN, null_mut()),
                E_POINTER
            );
            drop(unknown);
            assert_eq!(com_call_release(obj.into_raw()), 0);
        }
    }

    #[test]
    fn handler_embedding_immediate_delayed_failure_and_reentrant_close() {
        unsafe {
            let declared: Embed = OleCreateEmbeddingHelper;
            let addr = crate::lookup("ole32.dll", "OleCreateEmbeddingHelper").unwrap();
            assert_eq!(addr, declared as *const ());
            let create = std::mem::transmute::<*const (), Embed>(addr);
            let factory = factory(S_OK);
            let mut out = null_mut();
            assert_eq!(
                create(&CLASS, null_mut(), 4, factory.cast(), &IID_OBJECT, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(
                create(
                    &CLASS,
                    null_mut(),
                    INPROC_SERVER,
                    factory.cast(),
                    &IID_OBJECT,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(OleIsRunning(out), TRUE);
            assert_eq!((*factory).inner.calls.load(Ordering::Relaxed), 1);
            assert_eq!(OleRun(out), S_OK);
            assert_eq!((*factory).inner.calls.load(Ordering::Relaxed), 1);
            assert_eq!(OleLockRunning(out, TRUE, FALSE), S_OK);
            assert_eq!(OleLockRunning(out, FALSE, TRUE), S_OK);
            assert_eq!(OleIsRunning(out), FALSE);
            assert_eq!(com_call_release(out), 0);
            assert_eq!(ComObj::ref_count(factory), 1);

            assert_eq!(
                create(
                    &CLASS,
                    null_mut(),
                    INPROC_SERVER | DELAYCREATE,
                    factory.cast(),
                    &IID_OBJECT,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(OleIsRunning(out), FALSE);
            assert_eq!((*factory).inner.calls.load(Ordering::Relaxed), 1);
            let names = crate::strings::to_wide_z("Container");
            assert_eq!(invoke(out, 5, &[names.as_ptr() as u64, 0]), S_OK);
            assert_eq!(OleRun(out), S_OK);
            assert_eq!(OleIsRunning(out), TRUE);
            assert_eq!((*factory).inner.calls.load(Ordering::Relaxed), 2);
            {
                let active = owner(out.cast()).current().unwrap();
                let server = owner(active.object.as_ptr().cast());
                assert_eq!(server.lock().config.names.0, names);
                let holder = server.events.ole.get().unwrap();
                assert_eq!(invoke(holder.as_ptr(), 8, &[]), S_OK);
                assert_eq!(OleIsRunning(out), FALSE);
                assert!(active.closed.load(Ordering::Acquire));
            }
            assert_eq!(OleRun(out), S_OK);
            assert_eq!((*factory).inner.calls.load(Ordering::Relaxed), 3);
            assert_eq!(com_call_release(out), 0);
            assert_eq!(com_call_release(factory.cast()), 0);

            let bad = self::factory(E_FAIL);
            assert_eq!(
                create(
                    &CLASS,
                    null_mut(),
                    INPROC_SERVER,
                    bad.cast(),
                    &IID_OBJECT,
                    &mut out
                ),
                E_FAIL
            );
            assert!(out.is_null());
            assert_eq!(com_call_release(bad.cast()), 0);
        }
    }

    #[test]
    fn handler_rejects_unmapped_factory_results_before_query_or_release() {
        unsafe extern "win64" fn broken(
            _: *mut ComObj<()>,
            _: Object,
            _: *const Guid,
            out: Out,
        ) -> HRESULT {
            out.write_unaligned(std::ptr::dangling_mut());
            S_OK
        }
        unsafe {
            static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                [
                    0,
                    com_add_ref::<()> as *const () as usize,
                    com_release::<()> as *const () as usize,
                    broken as *const () as usize,
                    0,
                ]
            });
            let factory = ComObj::new(table, ());
            let mut out = std::ptr::dangling_mut();
            assert_eq!(
                OleCreateEmbeddingHelper(
                    &CLASS,
                    null_mut(),
                    INPROC_SERVER,
                    factory.cast(),
                    &IID_OBJECT,
                    &mut out
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(com_call_release(factory.cast()), 0);
        }
    }

    #[test]
    fn handler_cached_dib_extent_persistence_and_ole_load_fallback() {
        unsafe {
            let (_backing, stg) = storage();
            assert_eq!(coml2::WriteClassStg(stg.as_ptr(), &DIB), S_OK);
            let obj = create(&DIB, &IID_OBJECT);
            let persist = obj.query_interface(&IID_PERSIST_STORAGE).unwrap();
            assert_eq!(invoke(persist.as_ptr(), 5, &[stg.as_ptr() as u64]), S_OK);
            assert_eq!(
                invoke(persist.as_ptr(), 5, &[stg.as_ptr() as u64]),
                CO_E_ALREADYINITIALIZED
            );
            let stream = storage_stream(stg.as_ptr(), OLE, 0, false).unwrap();
            let mut header = [1u8; 20];
            read_exact(&stream, &mut header).unwrap();
            assert_eq!(header[..4], VERSION.to_le_bytes());
            assert_eq!(header[4..], [0; 16]);
            drop(stream);
            let format = FormatEtc {
                cf: 8,
                ptd: null_mut(),
                aspect: 1,
                index: -1,
                tymed: TYMED_HGLOBAL,
            };
            let mut bytes = vec![0u8; 44];
            bytes[..4].copy_from_slice(&40u32.to_le_bytes());
            bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
            bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
            bytes[12..16].copy_from_slice(&[1, 0, 32, 0]);
            bytes[20..24].copy_from_slice(&4u32.to_le_bytes());
            bytes[24..28].copy_from_slice(&1000u32.to_le_bytes());
            bytes[28..32].copy_from_slice(&2000u32.to_le_bytes());
            bytes[40..].copy_from_slice(&[2, 4, 6, 255]);
            let data = obj.query_interface(&IID_DATA).unwrap();
            let mut medium = Medium {
                tymed: TYMED_HGLOBAL,
                data: alloc_global(&bytes).unwrap(),
                release: null_mut(),
            };
            assert_eq!(
                invoke(
                    data.as_ptr(),
                    7,
                    &[addr_of!(format) as u64, addr_of_mut!(medium) as u64, 0]
                ),
                S_OK
            );
            ReleaseStgMedium(addr_of_mut!(medium).cast());
            assert_eq!(invoke(persist.as_ptr(), 4, &[]), S_OK);
            assert_eq!(invoke(persist.as_ptr(), 7, &[stg.as_ptr() as u64, 1]), S_OK);
            assert_eq!(invoke(persist.as_ptr(), 8, &[0]), S_OK);
            assert_eq!(invoke(persist.as_ptr(), 4, &[]), S_FALSE);
            assert_eq!(invoke(persist.as_ptr(), 9, &[]), S_OK);
            drop((obj, data, persist));

            let mut loaded = null_mut();
            assert_eq!(
                OleLoad(
                    stg.as_ptr(),
                    IID_OBJECT.to_bytes().as_ptr(),
                    null_mut(),
                    &mut loaded
                ),
                S_OK
            );
            let obj = ComPtr::from_raw(loaded).unwrap();
            let mut extent = [0i32; 2];
            assert_eq!(
                invoke(obj.as_ptr(), 18, &[1, addr_of_mut!(extent) as u64]),
                S_OK
            );
            assert_eq!(extent, [100, 50]);
            let data = obj.query_interface(&IID_DATA).unwrap();
            assert_eq!(invoke(data.as_ptr(), 5, &[addr_of!(format) as u64]), S_OK);
            assert_eq!(
                invoke(
                    data.as_ptr(),
                    3,
                    &[addr_of!(format) as u64, addr_of_mut!(medium) as u64]
                ),
                S_OK
            );
            assert_eq!(read_global(medium.data).unwrap(), bytes);
            ReleaseStgMedium(addr_of_mut!(medium).cast());
        }
    }

    #[test]
    fn handler_rejects_short_wrong_version_and_linked_ole_streams() {
        unsafe {
            let (_backing, stg) = storage();
            assert_eq!(coml2::WriteClassStg(stg.as_ptr(), &CLASS), S_OK);
            let mut contents = vec![0; 20];
            for i in 0..3 {
                let stream = storage_stream(stg.as_ptr(), OLE, 0x1001, true).unwrap();
                if i == 2 {
                    contents[..4].copy_from_slice(&VERSION.to_le_bytes());
                    contents[4] = 1;
                }
                write_exact(&stream, &contents[..if i == 0 { 19 } else { 20 }]).unwrap();
                drop(stream);
                let mut output = 1usize as Object;
                let hr = OleLoad(
                    stg.as_ptr(),
                    IID_OBJECT.to_bytes().as_ptr(),
                    null_mut(),
                    &mut output,
                );
                assert_eq!(hr, if i == 2 { E_NOTIMPL } else { DV_E_CLIPFORMAT });
                assert!(output.is_null());
            }
        }
    }
}
