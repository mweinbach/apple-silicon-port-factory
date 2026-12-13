//! Aggregate fixed-presentation media sources behind one IMFMediaSource.
//! The streams of each source retain their original media type handlers,
//! sample queues and request tokens. The aggregate assigns distinct stream
//! IDs and combines source-level notifications across the selected members.
//!
//! See https://learn.microsoft.com/windows/win32/api/mfidl/nf-mfidl-mfcreateaggregatesource
//! and https://learn.microsoft.com/windows/win32/medfound/writing-a-custom-media-source.
//! Wine 12.0-rc2 dlls/mf/mf.spec lists this entry point without a body.

mod control;
pub(super) mod descriptors;
mod events;

use super::source_reader::{ME_SOURCE_SEEKED, ME_SOURCE_STARTED};
use super::{
    check_hr, receive_com, IID_IMFMediaSource, IID_IMFMediaStream, ME_END_OF_PRESENTATION,
    ME_ERROR, ME_NEW_STREAM, ME_SOURCE_PAUSED, ME_SOURCE_STOPPED, ME_UPDATED_STREAM,
};
use crate::com::{
    com_call_slot, com_call_slot_raw, guid, read_guid, register_vtable, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_INVALIDSTREAMNUMBER, MF_E_INVALID_POSITION, MF_E_INVALID_STATE_TRANSITION,
    MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_NOTACCEPTING, MF_E_SHUTDOWN,
    MF_E_UNSUPPORTED_REPRESENTATION, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mfplat::{IID_IMFMediaEventGenerator, MFCreateEventQueue, E_UNEXPECTED};
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use control::State;
use descriptors::Layout;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

fn status(result: Hr<()>) -> HRESULT {
    result.map_or_else(|hr| hr, |_| S_OK)
}

unsafe fn invoke(obj: Object, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj, slot, args).map_or(E_UNEXPECTED, |v| v as HRESULT)
}

unsafe fn read_u32(obj: Object, slot: usize) -> Hr<u32> {
    let mut value = 0;
    check_hr(com_call_slot(obj, slot, addr_of_mut!(value) as u64, 0, 0))?;
    Ok(value)
}

#[repr(C)]
struct Source {
    table: usize,
    layout: Layout,
    queue: ComPtr,
    state: Mutex<State>,
}

#[repr(C)]
struct Stream {
    table: usize,
    parent: Arc<Source>,
    index: usize,
    child: ComPtr,
}

// Strong Arc references correspond to COM references. Child event readers
// use Weak so an outstanding subscription never owns the aggregate.
unsafe fn retain<T>(this: *const T) -> Arc<T> {
    Arc::increment_strong_count(this);
    Arc::from_raw(this)
}

unsafe extern "win64" fn add_ref<T>(this: *const T) -> u32 {
    if this.is_null() {
        return 0;
    }
    let value = ManuallyDrop::new(retain(this));
    Arc::strong_count(&value) as u32
}

unsafe extern "win64" fn release<T>(this: *const T) -> u32 {
    if this.is_null() {
        return 0;
    }
    let value = Arc::from_raw(this);
    (Arc::strong_count(&value) - 1) as u32
}

trait Generator: Sized {
    const ID: Guid;
    fn target(&self) -> Hr<Object>;
}

impl Generator for Source {
    const ID: Guid = IID_IMFMediaSource;
    fn target(&self) -> Hr<Object> {
        self.active()?;
        Ok(self.queue.as_ptr())
    }
}

impl Generator for Stream {
    const ID: Guid = IID_IMFMediaStream;
    fn target(&self) -> Hr<Object> {
        self.parent.active()?;
        Ok(self.child.as_ptr())
    }
}

unsafe extern "win64" fn query<T: Generator>(
    this: *const T,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    if this.is_null() {
        return E_INVALIDARG;
    }
    if iid != IID_IUnknown && iid != IID_IMFMediaEventGenerator && iid != T::ID {
        return E_NOINTERFACE;
    }
    add_ref(this);
    out.write_unaligned(this.cast_mut().cast());
    S_OK
}

unsafe fn dispatch<T: Generator>(this: *const T, slot: usize, args: &[u64]) -> HRESULT {
    match (*this).target() {
        Ok(target) => invoke(target, slot, args),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get<T: Generator>(
    this: *const T,
    flags: u32,
    out: *mut Object,
) -> HRESULT {
    dispatch(this, 3, &[flags as u64, out as u64])
}

unsafe extern "win64" fn begin<T: Generator>(
    this: *const T,
    callback: Object,
    state: Object,
) -> HRESULT {
    dispatch(this, 4, &[callback as u64, state as u64])
}

unsafe extern "win64" fn end<T: Generator>(
    this: *const T,
    result: Object,
    out: *mut Object,
) -> HRESULT {
    dispatch(this, 5, &[result as u64, out as u64])
}

unsafe extern "win64" fn queue<T: Generator>(
    this: *const T,
    kind: u32,
    ext: *const Guid,
    hr: HRESULT,
    value: *const u8,
) -> HRESULT {
    // A source uses IMFMediaEventQueue::QueueEventParamVar, whereas
    // IMFMediaStream inherits IMFMediaEventGenerator::QueueEvent directly.
    let slot = if T::ID == IID_IMFMediaSource { 7 } else { 6 };
    dispatch(
        this,
        slot,
        &[kind as u64, ext as u64, hr as u32 as u64, value as u64],
    )
}

fn generator<T: Generator>() -> [usize; 7] {
    [
        query::<T> as *const () as usize,
        add_ref::<T> as *const () as usize,
        release::<T> as *const () as usize,
        get::<T> as *const () as usize,
        begin::<T> as *const () as usize,
        end::<T> as *const () as usize,
        queue::<T> as *const () as usize,
    ]
}

unsafe extern "win64" fn parent(this: *const Stream, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let source = &(*this).parent;
    if let Err(hr) = source.active() {
        return hr;
    }
    out.write_unaligned(Arc::into_raw(Arc::clone(source)).cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn descriptor(this: *const Stream, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let stream = &*this;
    if let Err(hr) = stream.parent.active() {
        return hr;
    }
    out.write_unaligned(
        stream.parent.layout.streams[stream.index]
            .public
            .clone()
            .into_raw(),
    );
    S_OK
}

unsafe extern "win64" fn request(this: *const Stream, token: Object) -> HRESULT {
    dispatch(this, 9, &[token as u64])
}

fn stream_table() -> usize {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            let mut slots = [0; 10];
            slots[..7].copy_from_slice(&generator::<Stream>());
            slots[7] = parent as *const () as usize;
            slots[8] = descriptor as *const () as usize;
            slots[9] = request as *const () as usize;
            register_vtable(slots)
        })
        .as_ptr() as usize
}

impl Source {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn active(&self) -> Hr<()> {
        if self.lock().shutdown {
            Err(MF_E_SHUTDOWN)
        } else {
            Ok(())
        }
    }
}

unsafe extern "win64" fn characteristics(this: *const Source, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let source = &*this;
    match source
        .active()
        .and_then(|_| source.layout.characteristics())
    {
        Err(hr) => hr,
        Ok(flags) => {
            out.write_unaligned(flags);
            S_OK
        }
    }
}

unsafe extern "win64" fn presentation(this: *const Source, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let source = &*this;
    if let Err(hr) = source.active() {
        return hr;
    }
    com_call_slot(source.layout.master.as_ptr(), 37, out as u64, 0, 0)
}

fn source_table() -> usize {
    static TABLE: OnceLock<[usize; 13]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            let mut slots = [0; 13];
            slots[..7].copy_from_slice(&generator::<Source>());
            slots[7] = characteristics as *const () as usize;
            slots[8] = presentation as *const () as usize;
            slots[9] = control::start as *const () as usize;
            slots[10] = control::stop as *const () as usize;
            slots[11] = control::pause as *const () as usize;
            slots[12] = control::shutdown as *const () as usize;
            register_vtable(slots)
        })
        .as_ptr() as usize
}

unsafe fn create(collection: Object) -> Hr<Arc<Source>> {
    let layout = Layout::read(collection)?;
    let queue = receive_com(|out| MFCreateEventQueue(out))?;
    let state = Mutex::new(State::new(layout.members.len(), layout.streams.len()));
    Ok(Arc::new(Source {
        table: source_table(),
        layout,
        queue,
        state,
    }))
}

pub unsafe extern "win64" fn MFCreateAggregateSource(
    collection: Object,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if collection.is_null() {
        return E_POINTER;
    }
    match create(collection) {
        Ok(source) => {
            out.write_unaligned(Arc::into_raw(source).cast_mut().cast());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests;
