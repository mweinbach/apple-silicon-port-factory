//! Playlist source and presentation providers. ABI and COM identity based on
//! Wine 12.0-rc2 include/mfidl.idl and dlls/mf/topology.c (Copyright 2017
//! Nikolay Sivov, LGPL-2.1-or-later). Queue and playback behavior follow the
//! Windows SDK's "Using the Sequencer Source" and "Sequencer Source Events".

mod control;
mod events;
mod segments;
mod stream;

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::{offset_of, ManuallyDrop};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use super::{
    check_hr, receive_com, IID_IMFMediaSource, MFGetService, ME_END_OF_PRESENTATION, ME_ERROR,
    ME_NEW_STREAM, ME_SOURCE_PAUSED, ME_SOURCE_STOPPED, ME_UPDATED_STREAM,
};
use crate::com::{
    com_call_slot, com_call_slot_raw, guid, read_guid, register_vtable_once, write_null_out,
    ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_INVALIDREQUEST, MF_E_NOTACCEPTING, MF_E_NOT_INITIALIZED, MF_E_SHUTDOWN,
    MF_E_UNSUPPORTED_SERVICE,
};
use crate::misc::mfplat::{IID_IMFGetService, IID_IMFMediaEventGenerator, MFCreateEventQueue};
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use segments::{Backend, Canceled, Segment};

const IID_SEQUENCER: Guid = guid("197cd219-19cb-4de1-a64c-acf2edcbe59e");
const IID_TOPOLOGY_PROVIDER: Guid = guid("0e1d6009-c9f3-442d-8c51-a42d2d49452f");
const IID_PRESENTATION_PROVIDER: Guid = guid("0e1d600a-c9f3-442d-8c51-a42d2d49452f");
const LAST: u32 = 1;
const INVALID_ID: u32 = u32::MAX;
const UNKNOWN_ID: HRESULT = 0xc00d61acu32 as HRESULT;
const CANCELED: HRESULT = 0x000d61ad;
const ME_NEW_PRESENTATION: u32 = 113;
const ME_SOURCE_STARTED: u32 = 201;
const ME_SOURCE_SEEKED: u32 = 203;
const ME_END_SEGMENT: u32 = 218;
const ME_TOPOLOGY_UPDATED: u32 = 222;

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

fn status(result: Hr<()>) -> HRESULT {
    result.map_or_else(|hr| hr, |_| S_OK)
}

unsafe fn number(object: Object, slot: usize) -> Hr<u32> {
    let mut value = 0u32;
    check_hr(com_call_slot(
        object,
        slot,
        &mut value as *mut u32 as u64,
        0,
        0,
    ))?;
    Ok(value)
}

unsafe fn result_object(out: *mut Object, action: impl FnOnce() -> Hr<ComPtr>) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match action() {
        Ok(value) => {
            out.write_unaligned(value.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Phase {
    #[default]
    Stopped,
    Playing,
    Paused,
    Waiting,
}

struct Item {
    segment: Arc<Segment>,
    last: bool,
}

enum Job {
    Source(Arc<Backend>, Hr<ComPtr>),
    Update(u32, ComPtr),
}

#[derive(Default)]
struct State {
    shutdown: bool,
    busy: bool,
    jobs: VecDeque<Job>,
    id: u32,
    entries: Vec<Item>,
    backends: Vec<Arc<Backend>>,
    canceled: HashMap<usize, Canceled>,
    streams: HashMap<usize, Weak<stream::Stream>>,
    current: Option<Arc<Segment>>,
    preroll: Option<Arc<Segment>>,
    phase: Phase,
}

impl State {
    fn active(&self) -> Hr<()> {
        if self.shutdown {
            Err(MF_E_SHUTDOWN)
        } else {
            Ok(())
        }
    }

    fn find(&self, id: u32) -> Hr<usize> {
        self.active()?;
        self.entries
            .iter()
            .position(|item| item.segment.id == id)
            .ok_or(UNKNOWN_ID)
    }

    fn current(&self) -> Hr<Arc<Segment>> {
        self.active()?;
        self.current
            .clone()
            .or_else(|| self.entries.first().map(|i| i.segment.clone()))
            .ok_or(MF_E_NOT_INITIALIZED)
    }

    fn attach(&mut self, backend: &Arc<Backend>) {
        if !self.backends.iter().any(|old| Arc::ptr_eq(old, backend)) {
            self.backends.push(backend.clone());
        }
    }
}

enum Context {
    Live(Arc<Segment>),
    Canceled(u32),
}

#[repr(C)]
struct Sequence {
    primary: usize,
    source: usize,
    topology: usize,
    presentation: usize,
    service: usize,
    events: ComPtr,
    state: Mutex<State>,
}

const SOURCE: usize = offset_of!(Sequence, source);
const TOPOLOGY: usize = offset_of!(Sequence, topology);
const PRESENTATION: usize = offset_of!(Sequence, presentation);
const SERVICE: usize = offset_of!(Sequence, service);

impl Sequence {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn source(&self) -> Object {
        std::ptr::addr_of!(self.source).cast_mut().cast()
    }

    unsafe fn context(&self, pd: Object) -> Hr<Context> {
        self.lock().active()?;
        let key = segments::identity(pd)?;
        let state = self.lock();
        state.active()?;
        if let Some(segment) = state
            .current
            .iter()
            .chain(state.entries.iter().map(|i| &i.segment))
            .find(|s| s.matches(&key))
        {
            return Ok(Context::Live(segment.clone()));
        }
        state
            .canceled
            .get(&key.as_usize())
            .map(|old| Context::Canceled(old.id))
            .ok_or(E_INVALIDARG)
    }

    unsafe fn live(&self, pd: Object) -> Hr<Arc<Segment>> {
        match self.context(pd)? {
            Context::Live(segment) => Ok(segment),
            Context::Canceled(_) => Err(E_INVALIDARG),
        }
    }

    // A guest source can call Invoke inline while accepting Start. Serialize
    // actions without holding the state lock across any COM call or Release.
    unsafe fn edit(self: &Arc<Self>, action: impl FnOnce() -> Hr<()>) -> HRESULT {
        {
            let mut state = self.lock();
            if state.shutdown {
                return MF_E_SHUTDOWN;
            }
            if state.busy {
                return MF_E_NOTACCEPTING;
            }
            state.busy = true;
        }
        let result = action();
        self.drain();
        status(result)
    }

    unsafe fn push(self: &Arc<Self>, job: Job) {
        {
            let mut state = self.lock();
            if state.shutdown {
                return;
            }
            state.jobs.push_back(job);
            if state.busy {
                return;
            }
            state.busy = true;
        }
        self.drain();
    }

    unsafe fn drain(self: &Arc<Self>) {
        loop {
            let job = {
                let mut state = self.lock();
                let Some(job) = state.jobs.pop_front() else {
                    state.busy = false;
                    return;
                };
                job
            };
            let result = match job {
                Job::Source(backend, event) => event.and_then(|e| self.accept(&backend, e)),
                Job::Update(id, topology) => {
                    let hr = status(self.update(id, topology.as_ptr()));
                    self.signal(ME_TOPOLOGY_UPDATED, hr)
                }
            };
            if let Err(hr) = result {
                if hr != MF_E_SHUTDOWN {
                    let _ = self.signal(ME_ERROR, hr);
                }
            }
        }
    }

    unsafe fn update(self: &Arc<Self>, id: u32, topology: Object) -> Hr<()> {
        let new = Segment::build(self, id, topology)?;
        let old = {
            let mut state = self.lock();
            let index = state.find(id)?;
            state.attach(&new.backend);
            std::mem::replace(&mut state.entries[index].segment, new)
        };
        self.remember(&old);
        self.refresh()
    }

    fn remember(&self, segment: &Segment) {
        let removed = segment.canceled();
        let prior = self
            .lock()
            .canceled
            .insert(removed.first.as_usize(), removed);
        drop(prior);
    }
}

unsafe fn retain<const OFFSET: usize>(this: Object) -> Arc<Sequence> {
    let ptr = this.byte_sub(OFFSET).cast::<Sequence>();
    Arc::increment_strong_count(ptr);
    Arc::from_raw(ptr)
}

unsafe extern "win64" fn query<const OFFSET: usize>(
    this: Object,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    let next = if iid == IID_IUnknown || iid == IID_SEQUENCER {
        0
    } else if iid == IID_IMFMediaSource || iid == IID_IMFMediaEventGenerator {
        SOURCE
    } else if iid == IID_TOPOLOGY_PROVIDER {
        TOPOLOGY
    } else if iid == IID_PRESENTATION_PROVIDER {
        PRESENTATION
    } else if iid == IID_IMFGetService || iid == super::mf182::IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS {
        SERVICE
    } else {
        return E_NOINTERFACE;
    };
    let owner = Arc::into_raw(retain::<OFFSET>(this));
    out.write_unaligned(owner.byte_add(next).cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn add<const OFFSET: usize>(this: Object) -> u32 {
    let owner = ManuallyDrop::new(retain::<OFFSET>(this));
    Arc::strong_count(&owner) as u32
}

unsafe extern "win64" fn release<const OFFSET: usize>(this: Object) -> u32 {
    let owner = Arc::from_raw(this.byte_sub(OFFSET).cast::<Sequence>());
    (Arc::strong_count(&owner) - 1) as u32
}

unsafe extern "win64" fn append(
    this: Object,
    topology: Object,
    flags: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(INVALID_ID);
    if topology.is_null() || flags & !LAST != 0 {
        return E_INVALIDARG;
    }
    let owner = retain::<0>(this);
    owner.edit(|| {
        let id = owner
            .lock()
            .id
            .checked_add(1)
            .filter(|id| *id != INVALID_ID)
            .ok_or(E_OUTOFMEMORY)?;
        let segment = Segment::build(&owner, id, topology)?;
        {
            let mut state = owner.lock();
            state.active()?;
            state.id = id;
            state.attach(&segment.backend);
            state.entries.push(Item {
                last: flags & LAST != 0,
                segment,
            });
        }
        out.write_unaligned(id);
        owner.refresh()
    })
}

unsafe extern "win64" fn delete(this: Object, id: u32) -> HRESULT {
    let owner = retain::<0>(this);
    owner.edit(|| owner.delete(id))
}

unsafe extern "win64" fn context(
    this: Object,
    pd: Object,
    id: *mut u32,
    out: *mut Object,
) -> HRESULT {
    if !id.is_null() {
        id.write_unaligned(INVALID_ID);
    }
    write_null_out(out);
    let owner = retain::<0>(this);
    match owner.context(pd) {
        Ok(Context::Canceled(old)) => {
            if !id.is_null() {
                id.write_unaligned(old);
            }
            CANCELED
        }
        Ok(Context::Live(segment)) => {
            if !id.is_null() {
                id.write_unaligned(segment.id);
            }
            if !out.is_null() {
                out.write_unaligned(segment.original.clone().into_raw());
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn update(this: Object, id: u32, topology: Object) -> HRESULT {
    let owner = retain::<0>(this);
    if let Err(hr) = owner.lock().find(id) {
        return hr;
    }
    let Some(input) = ComPtr::retain(topology) else {
        return E_INVALIDARG;
    };
    events::schedule(&owner, id, input)
}

unsafe extern "win64" fn flags(this: Object, id: u32, flags: u32) -> HRESULT {
    if flags & !LAST != 0 {
        return E_INVALIDARG;
    }
    let owner = retain::<0>(this);
    owner.edit(|| {
        {
            let mut state = owner.lock();
            let index = state.find(id)?;
            state.entries[index].last = flags & LAST != 0;
        }
        owner.refresh()
    })
}

unsafe extern "win64" fn topology(this: Object, pd: Object, out: *mut Object) -> HRESULT {
    result_object(out, || {
        let owner = retain::<TOPOLOGY>(this);
        owner.live(pd)?.topology(owner.source(), pd)
    })
}

unsafe extern "win64" fn finish(this: Object, pd: Object) -> HRESULT {
    let owner = retain::<PRESENTATION>(this);
    owner.edit(|| {
        let segment = owner.live(pd)?;
        if !owner
            .lock()
            .current
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &segment))
        {
            return Err(MF_E_INVALIDREQUEST);
        }
        owner.end(true)
    })
}

unsafe extern "win64" fn service(
    this: Object,
    service: *const Guid,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() || service.is_null() || iid.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let owner = retain::<SERVICE>(this);
    let segment = match owner.lock().current() {
        Ok(segment) => segment,
        Err(MF_E_NOT_INITIALIZED) => return MF_E_UNSUPPORTED_SERVICE,
        Err(hr) => return hr,
    };
    for member in segment.backend.members.values() {
        let hr = MFGetService(member.as_ptr(), service, iid, out);
        if hr != MF_E_UNSUPPORTED_SERVICE && hr != E_NOINTERFACE {
            return hr;
        }
    }
    MF_E_UNSUPPORTED_SERVICE
}

unsafe extern "win64" fn service_multiple(
    this: Object, service: *const Guid, iid: *const Guid, out: *mut Object,
) -> HRESULT {
    let (service, iid) = match super::mf182::validate_service_args(service, iid, out) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if let Err(hr) = super::mf182::clear_out_checked(out) {
        return hr;
    }
    let owner = retain::<SERVICE>(this);
    let segment = match owner.lock().current() {
        Ok(segment) => segment,
        Err(MF_E_NOT_INITIALIZED) => return MF_E_UNSUPPORTED_SERVICE,
        Err(hr) => return hr,
    };
    let members: Vec<_> = segment.backend.members.values().map(|m| m.as_ptr()).collect();
    super::mf182::collect_service_providers(&members, &service, &iid, out)
}

fn provider<const OFFSET: usize>(table: &'static OnceLock<[usize; 4]>, method: usize) -> usize {
    register_vtable_once(table, || {
        [
            query::<OFFSET> as *const () as usize,
            add::<OFFSET> as *const () as usize,
            release::<OFFSET> as *const () as usize,
            method,
        ]
    }) as usize
}

pub(super) unsafe fn create(reserved: Object, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if !reserved.is_null() {
        return E_INVALIDARG;
    }
    let events = match receive_com(|p| MFCreateEventQueue(p)) {
        Ok(events) => events,
        Err(hr) => return hr,
    };
    static PRIMARY: OnceLock<[usize; 8]> = OnceLock::new();
    static TOPOLOGY_TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    static END_TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    static SERVICE_TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let primary = register_vtable_once(&PRIMARY, || {
        [
            query::<0> as *const () as usize,
            add::<0> as *const () as usize,
            release::<0> as *const () as usize,
            append as *const () as usize,
            delete as *const () as usize,
            context as *const () as usize,
            update as *const () as usize,
            flags as *const () as usize,
        ]
    }) as usize;
    let object = Arc::new(Sequence {
        primary,
        source: control::source_table(),
        topology: provider::<TOPOLOGY>(&TOPOLOGY_TABLE, topology as *const () as usize),
        presentation: provider::<PRESENTATION>(&END_TABLE, finish as *const () as usize),
        service: register_vtable_once(&SERVICE_TABLE, || [
            query::<SERVICE> as *const () as usize,
            add::<SERVICE> as *const () as usize,
            release::<SERVICE> as *const () as usize,
            service as *const () as usize,
            service_multiple as *const () as usize,
        ]) as usize,
        events,
        state: Mutex::new(State::default()),
    });
    out.write_unaligned(Arc::into_raw(object).cast_mut().cast());
    S_OK
}

#[cfg(test)]
mod tests;
