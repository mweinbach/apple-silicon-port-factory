//! Live, one-stream audio source. The event sequence follows the existing
//! wave source and the IMFMediaSource/IMFMediaStream contracts. Source,
//! shutdown and stream views share one reference count, with distinct
//! source and stream IUnknown identities.
use super::*;
use crate::com::{read_guid, register_vtable_once, IID_IUnknown};
use crate::misc::mf::{
    source_reader::{ME_SOURCE_STARTED, ME_STREAM_STARTED},
    IID_IMFMediaSource, IID_IMFMediaStream, ME_ERROR, ME_MEDIA_SAMPLE, ME_NEW_STREAM,
    ME_SOURCE_STOPPED, ME_STREAM_STOPPED, ME_UPDATED_STREAM,
};
use crate::misc::mferror::{
    MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER, MF_E_INVALID_STATE_TRANSITION,
    MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_NOTACCEPTING,
    MF_E_SHUTDOWN, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFShutdown, MFCancelWorkItem, MFCreateEventQueue,
    MFCreateMediaType, MFCreatePresentationDescriptor, MFCreateStreamDescriptor,
    MFInitMediaTypeFromWaveFormatEx,
};
use crate::types::{E_NOINTERFACE, E_POINTER};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Mutex, OnceLock,
};
pub(super) mod packets;
use packets::Capture;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Source,
    Stream,
    Shutdown,
}
#[repr(C)]
struct Interface {
    vtable: *const usize,
    owner: *mut Source,
    view: View,
}
type This = *mut Interface;
#[derive(Default)]
struct State {
    closed: bool,
    announced: bool,
    capture: Option<Capture>,
    requests: VecDeque<Option<ComPtr>>,
    epoch: u64,
    work_key: Option<u64>,
    processing: bool,
}

struct Source {
    source: Interface,
    stream: Interface,
    shutdown: Interface,
    refs: AtomicU32,
    events: ComPtr,
    stream_events: ComPtr,
    descriptor: ComPtr,
    presentation: ComPtr,
    endpoint: Arc<AudioEndpoint>,
    state: Mutex<State>,
}

impl Source {
    fn view(&self, kind: View) -> This {
        let interface = match kind {
            View::Source => &self.source,
            View::Stream => &self.stream,
            View::Shutdown => &self.shutdown,
        };
        (interface as *const Interface).cast_mut()
    }
    fn events(&self, kind: View) -> Object {
        if kind == View::Stream {
            self.stream_events.as_ptr()
        } else {
            self.events.as_ptr()
        }
    }
    unsafe fn queue(&self, view: View, kind: u32, status: HRESULT, value: Object) -> HRESULT {
        let slot = if value.is_null() { 7 } else { 8 };
        let args = [
            kind as u64,
            &Guid::ZERO as *const Guid as u64,
            status as u32 as u64,
            value as u64,
        ];
        com_call_slot_raw(self.events(view), slot, &args).map_or(E_UNEXPECTED, |v| v as HRESULT)
    }
    fn closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }
}
unsafe fn owner<'a>(this: This) -> &'a Source {
    &*(*this).owner
}
unsafe extern "win64" fn query(this: This, riid: *const Guid, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let stream = (*this).view == View::Stream;
    let kind = if iid == IID_IUnknown || iid == IID_IMFMediaEventGenerator {
        if stream {
            View::Stream
        } else {
            View::Source
        }
    } else if !stream && iid == IID_IMFMediaSource {
        View::Source
    } else if !stream && iid == IID_IMFShutdown {
        View::Shutdown
    } else if stream && iid == IID_IMFMediaStream {
        View::Stream
    } else {
        return E_NOINTERFACE;
    };
    add_ref(this);
    out.write_unaligned(owner(this).view(kind).cast());
    S_OK
}
unsafe extern "win64" fn add_ref(this: This) -> u32 {
    owner(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn release(this: This) -> u32 {
    let ptr = (*this).owner;
    let refs = (*ptr).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if refs == 0 {
        drop(Box::from_raw(ptr));
    }
    refs
}

unsafe fn events(this: This) -> Object {
    owner(this).events((*this).view)
}
unsafe extern "win64" fn get_event(this: This, flags: u32, out: *mut Object) -> HRESULT {
    com_call_slot(events(this), 3, flags as u64, out as u64, 0)
}
unsafe extern "win64" fn begin_event(this: This, callback: Object, state: Object) -> HRESULT {
    com_call_slot(events(this), 4, callback as u64, state as u64, 0)
}
unsafe extern "win64" fn end_event(this: This, result: Object, out: *mut Object) -> HRESULT {
    com_call_slot(events(this), 5, result as u64, out as u64, 0)
}
unsafe extern "win64" fn queue_event(
    this: This,
    kind: u32,
    ext: *const Guid,
    hr: HRESULT,
    value: *const u8,
) -> HRESULT {
    let args = [kind as u64, ext as u64, hr as u32 as u64, value as u64];
    com_call_slot_raw(events(this), 7, &args).map_or(E_UNEXPECTED, |v| v as HRESULT)
}
unsafe extern "win64" fn characteristics(this: This, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if owner(this).closed() {
        return MF_E_SHUTDOWN;
    }
    out.write_unaligned(0x81); // IS_LIVE | DOES_NOT_USE_NETWORK
    S_OK
}
unsafe extern "win64" fn presentation(this: This, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let source = owner(this);
    if source.closed() {
        return MF_E_SHUTDOWN;
    }
    com_call_slot(source.presentation.as_ptr(), 37, out as u64, 0, 0)
}
unsafe fn validate(pd: Object) -> Result<(), HRESULT> {
    let mut count = 0u32;
    check_hr(com_call_slot(pd, 33, &mut count as *mut _ as u64, 0, 0))?;
    if count != 1 {
        return Err(E_INVALIDARG);
    }
    let mut selected = 0i32;
    let sd =
        receive_com(|out| com_call_slot(pd, 34, 0, &mut selected as *mut _ as u64, out as u64))?;
    if selected == 0 {
        return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
    }
    let mut id = 0u32;
    check_hr(com_call_slot(
        sd.as_ptr(),
        33,
        &mut id as *mut _ as u64,
        0,
        0,
    ))?;
    if id != 0 {
        return Err(MF_E_INVALIDSTREAMNUMBER);
    }
    Ok(())
}

unsafe extern "win64" fn start(
    this: This,
    pd: Object,
    format: *const Guid,
    position: *const u8,
) -> HRESULT {
    if pd.is_null() || position.is_null() {
        return E_POINTER;
    }
    let source = owner(this);
    if source.closed() {
        return MF_E_SHUTDOWN;
    }
    if read_guid(format).is_some_and(|v| v != Guid::ZERO) {
        return MF_E_UNSUPPORTED_TIME_FORMAT;
    }
    match position.cast::<u16>().read_unaligned() {
        0 => {}
        20 if position.add(8).cast::<i64>().read_unaligned() == 0 => {}
        _ => return MF_E_INVALIDREQUEST,
    }
    if let Err(hr) = validate(pd) {
        return hr;
    }
    // An IAudioClient is private to each run. No guest-supplied interfaces
    // are called while changing capture state.
    let capture = match Capture::open(Arc::clone(&source.endpoint)) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let announced = {
        let mut state = source.state.lock().unwrap();
        if state.closed {
            return MF_E_SHUTDOWN;
        }
        if state.capture.is_some() {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        state.capture = Some(capture);
        std::mem::replace(&mut state.announced, true)
    };
    let event = if announced {
        ME_UPDATED_STREAM
    } else {
        ME_NEW_STREAM
    };
    let hr = source.queue(View::Source, event, S_OK, source.view(View::Stream).cast());
    if hr < 0 {
        return hr;
    }
    let hr = source.queue(View::Stream, ME_STREAM_STARTED, S_OK, null_mut());
    if hr < 0 {
        return hr;
    }
    source.queue(View::Source, ME_SOURCE_STARTED, S_OK, null_mut())
}

unsafe fn halt(source: &Source, close: bool) -> HRESULT {
    let old = {
        let mut state = source.state.lock().unwrap();
        if state.closed {
            return MF_E_SHUTDOWN;
        }
        if !close && state.capture.is_none() {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        let next = State {
            closed: close,
            announced: state.announced,
            epoch: state.epoch.wrapping_add(1),
            ..Default::default()
        };
        std::mem::replace(&mut *state, next)
    };
    if let Some(key) = old.work_key {
        let _ = MFCancelWorkItem(key);
    }
    // Dropping retained request tokens and shutting down subscriptions
    // may reenter this source. Its new state is visible before release.
    drop(old);
    if close {
        let _ = com_call_slot(source.stream_events.as_ptr(), 9, 0, 0, 0);
        let _ = com_call_slot(source.events.as_ptr(), 9, 0, 0, 0);
        return S_OK;
    }
    let hr = source.queue(View::Stream, ME_STREAM_STOPPED, S_OK, null_mut());
    if hr < 0 {
        return hr;
    }
    source.queue(View::Source, ME_SOURCE_STOPPED, S_OK, null_mut())
}
unsafe extern "win64" fn stop(this: This) -> HRESULT {
    halt(owner(this), false)
}
unsafe extern "win64" fn pause(this: This) -> HRESULT {
    if owner(this).closed() {
        MF_E_SHUTDOWN
    } else {
        MF_E_INVALID_STATE_TRANSITION
    }
}
unsafe extern "win64" fn shutdown(this: This) -> HRESULT {
    halt(owner(this), true)
}
unsafe extern "win64" fn shutdown_status(this: This, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if !owner(this).closed() {
        return MF_E_INVALIDREQUEST;
    }
    out.write_unaligned(1); // MFSHUTDOWN_COMPLETED
    S_OK
}
unsafe extern "win64" fn parent(this: This, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let source = owner(this);
    if source.closed() {
        return MF_E_SHUTDOWN;
    }
    add_ref(this);
    out.write_unaligned(source.view(View::Source).cast());
    S_OK
}
unsafe extern "win64" fn descriptor(this: This, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let source = owner(this);
    if source.closed() {
        return MF_E_SHUTDOWN;
    }
    out.write_unaligned(source.descriptor.clone().into_raw());
    S_OK
}

fn interface(kind: View) -> Interface {
    static SOURCE: OnceLock<[usize; 13]> = OnceLock::new();
    static STREAM: OnceLock<[usize; 10]> = OnceLock::new();
    static SHUTDOWN: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = match kind {
        View::Source => register_vtable_once(&SOURCE, || {
            [
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                get_event as *const () as usize,
                begin_event as *const () as usize,
                end_event as *const () as usize,
                queue_event as *const () as usize,
                characteristics as *const () as usize,
                presentation as *const () as usize,
                start as *const () as usize,
                stop as *const () as usize,
                pause as *const () as usize,
                shutdown as *const () as usize,
            ]
        }),
        View::Stream => register_vtable_once(&STREAM, || {
            [
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                get_event as *const () as usize,
                begin_event as *const () as usize,
                end_event as *const () as usize,
                queue_event as *const () as usize,
                parent as *const () as usize,
                descriptor as *const () as usize,
                packets::request as *const () as usize,
            ]
        }),
        View::Shutdown => register_vtable_once(&SHUTDOWN, || {
            [
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                shutdown as *const () as usize,
                shutdown_status as *const () as usize,
            ]
        }),
    };
    Interface {
        view: kind,
        vtable,
        owner: null_mut(),
    }
}

pub(super) unsafe fn create(endpoint: Arc<AudioEndpoint>) -> Result<ComPtr, HRESULT> {
    let format = endpoint.mix_format().extensible_bytes();
    let media = receive_com(|p| MFCreateMediaType(p))?;
    check_hr(MFInitMediaTypeFromWaveFormatEx(
        media.as_ptr(),
        format.as_ptr(),
        format.len() as u32,
    ))?;
    let descriptor = receive_com(|p| MFCreateStreamDescriptor(0, 1, &media.as_ptr(), p))?;
    let handler = receive_com(|p| com_call_slot(descriptor.as_ptr(), 34, p as u64, 0, 0))?;
    check_hr(com_call_slot(
        handler.as_ptr(),
        6,
        media.as_usize() as u64,
        0,
        0,
    ))?;
    let presentation = receive_com(|p| MFCreatePresentationDescriptor(1, &descriptor.as_ptr(), p))?;
    check_hr(com_call_slot(presentation.as_ptr(), 35, 0, 0, 0))?;
    let obj = Box::into_raw(Box::new(Source {
        source: interface(View::Source),
        stream: interface(View::Stream),
        shutdown: interface(View::Shutdown),
        refs: AtomicU32::new(1),
        events: receive_com(|p| MFCreateEventQueue(p))?,
        stream_events: receive_com(|p| MFCreateEventQueue(p))?,
        descriptor,
        presentation,
        endpoint,
        state: Mutex::default(),
    }));
    (*obj).source.owner = obj;
    (*obj).stream.owner = obj;
    (*obj).shutdown.owner = obj;
    ComPtr::from_raw((*obj).view(View::Source).cast()).ok_or(E_UNEXPECTED)
}
