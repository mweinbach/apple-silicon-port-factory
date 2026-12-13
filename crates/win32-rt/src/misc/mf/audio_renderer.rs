//! Streaming audio renderer with a fixed IMFStreamSink. The endpoint mix
//! format is negotiated before opening a shared WASAPI render client.
//! Contracts adapted from Wine 12.0-rc2 dlls/mf/sar.c (Copyright 2019
//! Nikolay Sivov for CodeWeavers) and dlls/mf/tests/mf.c (Copyright 2017
//! Nikolay Sivov), LGPL-2.1-or-later.

mod client;
mod engine;

use super::{
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFPresentationTimeSource, IID_IMFStreamSink,
    MEDIASINK_FIXED_STREAMS,
};
use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, read_guid, register_vtable, ComPtr, Guid,
    IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_CLOCK_NO_TIME_SOURCE, MF_E_INVALIDINDEX, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER,
    MF_E_NOT_INITIALIZED, MF_E_NO_CLOCK, MF_E_NO_MORE_TYPES, MF_E_SHUTDOWN, MF_E_STREAMSINKS_FIXED,
    MF_E_STREAMSINK_REMOVED,
};
use crate::misc::mfplat::{
    attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore},
    format_helpers::MF_MEDIA_TYPE_AUDIO,
    IID_IMFActivate, IID_IMFGetService, IID_IMFMediaEventGenerator, IID_IMFMediaTypeHandler,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_OK};
use client::Config;
use engine::{Core, Presentation};
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;
type Interface = *mut View;
const MEDIASINK_CAN_PREROLL: u32 = 0x10;
const PREROLL: Guid = guid("5dfd4b2a-7674-4110-a4e6-8a68fd5f3688");

fn checked(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn status(result: Hr<()>) -> HRESULT {
    result.map_or_else(|hr| hr, |_| S_OK)
}

unsafe fn store<T>(out: *mut T, value: T) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(value);
    S_OK
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Kind {
    Sink,
    Event,
    Preroll,
    ClockSink,
    Source,
    Service,
    Rate,
    Volume,
    Channels,
    Policy,
    Stream,
    Handler,
    StreamService,
}

impl Kind {
    fn stream(self) -> bool {
        matches!(self, Self::Stream | Self::Handler | Self::StreamService)
    }
}

#[repr(C)]
struct View {
    vtbl: *const usize,
    owner: *mut Renderer,
    kind: Kind,
}

struct Renderer {
    refs: AtomicU32,
    core: Arc<Core>,
    views: Box<[View]>,
}

impl Renderer {
    fn view(&self, kind: Kind) -> Interface {
        let view = &self.views[kind as usize];
        debug_assert!(view.kind == kind);
        std::ptr::from_ref(view).cast_mut()
    }

    unsafe fn publish(&self, kind: Kind, out: *mut Object) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        self.refs.fetch_add(1, Ordering::AcqRel);
        out.write_unaligned(self.view(kind).cast());
        S_OK
    }

    fn unavailable(&self, stream: bool) -> Option<HRESULT> {
        self.core.lock().shutdown.then_some(if stream {
            MF_E_STREAMSINK_REMOVED
        } else {
            MF_E_SHUTDOWN
        })
    }

    unsafe fn detach(&self, old: Presentation) {
        if old.attached {
            let _ = com_call_slot(
                old.clock.as_ptr(),
                12,
                self.view(Kind::ClockSink) as u64,
                0,
                0,
            );
        }
    }
}

unsafe fn renderer<'a>(this: Interface) -> &'a Renderer {
    &*(*this).owner
}

unsafe extern "win64" fn query(this: Interface, iid: *const Guid, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    let Some(view) = this.as_ref() else {
        return E_INVALIDARG;
    };
    let requested = if matches!(view.kind, Kind::Volume | Kind::Channels | Kind::Policy) {
        match (view.kind, iid) {
            (_, IID_IUnknown)
            | (Kind::Volume, services::SIMPLE_VOLUME)
            | (Kind::Channels, services::STREAM_VOLUME)
            | (Kind::Policy, services::AUDIO_POLICY) => view.kind,
            _ => return E_NOINTERFACE,
        }
    } else if view.kind.stream() {
        match iid {
            IID_IUnknown | IID_IMFStreamSink | IID_IMFMediaEventGenerator => Kind::Stream,
            IID_IMFMediaTypeHandler => Kind::Handler,
            IID_IMFGetService => Kind::StreamService,
            _ => return E_NOINTERFACE,
        }
    } else {
        match iid {
            IID_IUnknown | IID_IMFMediaSink => Kind::Sink,
            IID_IMFMediaEventGenerator => Kind::Event,
            PREROLL => Kind::Preroll,
            IID_IMFClockStateSink => Kind::ClockSink,
            IID_IMFPresentationTimeSource => Kind::Source,
            IID_IMFGetService => Kind::Service,
            services::RATE_SUPPORT => Kind::Rate,
            _ => return E_NOINTERFACE,
        }
    };
    renderer(this).publish(requested, out)
}

unsafe extern "win64" fn add_ref(this: Interface) -> u32 {
    if this.is_null() {
        return 0;
    }
    renderer(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn release(this: Interface) -> u32 {
    if this.is_null() {
        return 0;
    }
    let owner = (*this).owner;
    let count = (*owner).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if count == 0 {
        let renderer = Box::from_raw(owner);
        // A clock state subscription owns its own reference until Shutdown.
        // Once the final interface is released, no subscription can remain.
        let _ = renderer.core.shutdown();
    }
    count
}

macro_rules! table {
    ($count:literal,$($handler:path),+ $(,)?)=>{{
        static TABLE:OnceLock<[usize;$count]>=OnceLock::new();
        TABLE.get_or_init(||register_vtable([
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            $($handler as *const () as usize),+
        ])).as_ptr()
    }};
}

mod services;

unsafe extern "win64" fn characteristics(this: Interface, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if let Some(hr) = renderer(this).unavailable(false) {
        return hr;
    }
    store(out, MEDIASINK_FIXED_STREAMS | MEDIASINK_CAN_PREROLL)
}

unsafe extern "win64" fn add_stream(
    this: Interface,
    _id: u32,
    _media: Object,
    _out: *mut Object,
) -> HRESULT {
    renderer(this)
        .unavailable(false)
        .unwrap_or(MF_E_STREAMSINKS_FIXED)
}

unsafe extern "win64" fn remove_stream(this: Interface, _id: u32) -> HRESULT {
    renderer(this)
        .unavailable(false)
        .unwrap_or(MF_E_STREAMSINKS_FIXED)
}

unsafe extern "win64" fn stream_count(this: Interface, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if let Some(hr) = renderer(this).unavailable(false) {
        return hr;
    }
    store(out, 1)
}

unsafe fn get_stream(this: Interface, id: u32, out: *mut Object, error: HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let owner = renderer(this);
    if let Some(hr) = owner.unavailable(false) {
        return hr;
    }
    if id != 0 {
        return error;
    }
    owner.publish(Kind::Stream, out)
}

unsafe extern "win64" fn by_index(this: Interface, index: u32, out: *mut Object) -> HRESULT {
    get_stream(this, index, out, MF_E_INVALIDINDEX)
}

unsafe extern "win64" fn by_id(this: Interface, id: u32, out: *mut Object) -> HRESULT {
    get_stream(this, id, out, MF_E_INVALIDSTREAMNUMBER)
}

unsafe extern "win64" fn set_clock(this: Interface, clock: Object) -> HRESULT {
    let owner = renderer(this);
    {
        let mut state = owner.core.lock();
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        if state.setting_clock {
            return MF_E_INVALIDREQUEST;
        }
        if state
            .presentation
            .as_ref()
            .is_some_and(|p| p.clock.as_ptr() == clock)
        {
            return S_OK;
        }
        state.setting_clock = true;
    }
    // Resolve and subscribe before replacing the previous clock. None of
    // these calls on caller-provided COM interfaces may hold the queue lock.
    let new = (|| -> Hr<Option<Presentation>> {
        let Some(clock) = ComPtr::retain(clock) else {
            return Ok(None);
        };
        let mut time_source = null_mut();
        checked(com_call_slot(
            clock.as_ptr(),
            9,
            addr_of_mut!(time_source) as u64,
            0,
            0,
        ))?;
        let source = ComPtr::from_raw(time_source).ok_or(MF_E_CLOCK_NO_TIME_SOURCE)?;
        // An installed renderer time source is already receiving synchronous
        // clock notifications directly. Avoid registering the same sink twice.
        let attached = source.as_ptr() != owner.view(Kind::Source).cast();
        if attached {
            checked(com_call_slot(
                clock.as_ptr(),
                11,
                owner.view(Kind::ClockSink) as u64,
                0,
                0,
            ))?;
        }
        Ok(Some(Presentation {
            clock: Arc::new(clock),
            attached,
        }))
    })();
    let (old, result) = {
        let mut state = owner.core.lock();
        state.setting_clock = false;
        match new {
            Err(hr) => return hr,
            Ok(new) if state.shutdown => (new, MF_E_SHUTDOWN),
            Ok(new) => (std::mem::replace(&mut state.presentation, new), S_OK),
        }
    };
    if let Some(old) = old {
        owner.detach(old);
    }
    result
}

unsafe extern "win64" fn get_clock(this: Interface, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let clock = {
        let state = renderer(this).core.lock();
        if state.shutdown {
            return MF_E_SHUTDOWN;
        }
        state.presentation.as_ref().map(|p| Arc::clone(&p.clock))
    };
    let Some(clock) = clock else {
        return MF_E_NO_CLOCK;
    };
    store(out, clock.as_ref().clone().into_raw())
}

unsafe extern "win64" fn shutdown(this: Interface) -> HRESULT {
    let owner = renderer(this);
    match owner.core.shutdown() {
        Ok(old) => {
            if let Some(old) = old {
                owner.detach(old);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn preroll(this: Interface, time: i64) -> HRESULT {
    renderer(this).core.preroll(time)
}

unsafe fn dispatch_event(this: Interface, slot: usize, args: &[u64]) -> HRESULT {
    let owner = renderer(this);
    let stream = (*this).kind.stream();
    if let Some(hr) = owner.unavailable(stream) {
        return hr;
    }
    let queue = if stream {
        &owner.core.stream_queue
    } else {
        &owner.core.sink_queue
    };
    com_call_slot_raw(queue.as_ptr(), slot, args).map_or(E_FAIL, |hr| hr as HRESULT)
}

unsafe extern "win64" fn get_event(this: Interface, flags: u32, out: *mut Object) -> HRESULT {
    dispatch_event(this, 3, &[flags as u64, out as u64])
}

unsafe extern "win64" fn begin_event(this: Interface, callback: Object, state: Object) -> HRESULT {
    dispatch_event(this, 4, &[callback as u64, state as u64])
}

unsafe extern "win64" fn end_event(this: Interface, result: Object, out: *mut Object) -> HRESULT {
    dispatch_event(this, 5, &[result as u64, out as u64])
}

unsafe extern "win64" fn queue_event(
    this: Interface,
    kind: u32,
    extended: *const Guid,
    hr: HRESULT,
    value: *const u8,
) -> HRESULT {
    dispatch_event(
        this,
        7,
        &[kind as u64, extended as u64, hr as u32 as u64, value as u64],
    )
}

unsafe extern "win64" fn parent_sink(this: Interface, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let owner = renderer(this);
    if let Some(hr) = owner.unavailable(true) {
        return hr;
    }
    owner.publish(Kind::Sink, out)
}

unsafe extern "win64" fn identifier(this: Interface, out: *mut u32) -> HRESULT {
    if let Some(hr) = renderer(this).unavailable(true) {
        return hr;
    }
    store(out, 0)
}

unsafe extern "win64" fn get_handler(this: Interface, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let owner = renderer(this);
    if let Some(hr) = owner.unavailable(true) {
        return hr;
    }
    owner.publish(Kind::Handler, out)
}

unsafe extern "win64" fn process_sample(this: Interface, sample: Object) -> HRESULT {
    status(renderer(this).core.submit(sample))
}

unsafe extern "win64" fn place_marker(
    this: Interface,
    kind: u32,
    _value: *const u8,
    context: *const u8,
) -> HRESULT {
    if kind > 3 {
        return E_INVALIDARG;
    }
    status(renderer(this).core.marker(context))
}

unsafe extern "win64" fn flush(this: Interface) -> HRESULT {
    status(renderer(this).core.flush())
}

unsafe extern "win64" fn supports(this: Interface, media: Object, closest: *mut Object) -> HRESULT {
    if !closest.is_null() {
        closest.write_unaligned(null_mut());
    }
    let owner = renderer(this);
    if let Some(hr) = owner.unavailable(true) {
        return hr;
    }
    status(owner.core.config.supports(media))
}

unsafe extern "win64" fn type_count(this: Interface, out: *mut u32) -> HRESULT {
    if let Some(hr) = renderer(this).unavailable(true) {
        return hr;
    }
    store(out, 1)
}

unsafe extern "win64" fn type_by_index(this: Interface, index: u32, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let owner = renderer(this);
    if let Some(hr) = owner.unavailable(true) {
        return hr;
    }
    if index != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    store(out, owner.core.preferred.clone().into_raw())
}

unsafe extern "win64" fn set_type(this: Interface, media: Object) -> HRESULT {
    status(renderer(this).core.set_type(media))
}

unsafe extern "win64" fn get_type(this: Interface, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let media = {
        let state = renderer(this).core.lock();
        if state.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        state.current.clone()
    };
    let Some(media) = media else {
        return MF_E_NOT_INITIALIZED;
    };
    store(out, media.as_ref().clone().into_raw())
}

unsafe extern "win64" fn major_type(this: Interface, out: *mut Guid) -> HRESULT {
    if let Some(hr) = renderer(this).unavailable(true) {
        return hr;
    }
    store(out, MF_MEDIA_TYPE_AUDIO)
}

unsafe fn create(attrs: Object) -> Hr<ComPtr> {
    let core = Core::new(Config::select(attrs)?)?;
    let interfaces = [
        (
            Kind::Sink,
            table!(
                12,
                characteristics,
                add_stream,
                remove_stream,
                stream_count,
                by_index,
                by_id,
                set_clock,
                get_clock,
                shutdown
            ),
        ),
        (
            Kind::Event,
            table!(7, get_event, begin_event, end_event, queue_event),
        ),
        (Kind::Preroll, table!(4, preroll)),
        (Kind::ClockSink, services::clock_sink()),
        (Kind::Source, services::source()),
        (Kind::Service, table!(4, services::get_service)),
        (Kind::Rate, services::rate_support()),
        (Kind::Volume, services::volume()),
        (Kind::Channels, services::channels()),
        (Kind::Policy, services::policy()),
        (
            Kind::Stream,
            table!(
                13,
                get_event,
                begin_event,
                end_event,
                queue_event,
                parent_sink,
                identifier,
                get_handler,
                process_sample,
                place_marker,
                flush
            ),
        ),
        (
            Kind::Handler,
            table!(
                9,
                supports,
                type_count,
                type_by_index,
                set_type,
                get_type,
                major_type
            ),
        ),
        (Kind::StreamService, table!(4, services::get_service)),
    ];
    let views = interfaces
        .into_iter()
        .map(|(kind, vtbl)| View {
            kind,
            vtbl,
            owner: null_mut(),
        })
        .collect();
    let mut renderer = Box::new(Renderer {
        refs: AtomicU32::new(1),
        core,
        views,
    });
    let owner = std::ptr::from_mut(&mut *renderer);
    for view in &mut renderer.views {
        view.owner = owner;
    }
    let sink = renderer.view(Kind::Sink).cast();
    let _ = Box::into_raw(renderer);
    Ok(ComPtr::from_raw(sink).unwrap())
}

pub unsafe extern "win64" fn MFCreateAudioRenderer(attrs: Object, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    match create(attrs) {
        Ok(sink) => store(out, sink.into_raw()),
        Err(hr) => hr,
    }
}

// Windows keeps the first SAR instance, even after ShutdownObject. This
// differs from activation objects that support DetachObject and recreation.
#[repr(C)]
struct Activation {
    attrs: AttrHeader,
    sink: Mutex<Option<Arc<ComPtr>>>,
}

unsafe extern "win64" fn activate_qi(this: usize, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_attr_common(this, iid, out, Some(IID_IMFActivate))
}

unsafe extern "win64" fn activate(
    this: *mut Activation,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if iid.is_null() {
        return E_POINTER;
    }
    let Some(act) = this.as_ref() else {
        return E_INVALIDARG;
    };
    let current = act.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let instance = match current {
        Some(instance) => instance,
        None => {
            let sink = match create(this.cast()) {
                Ok(sink) => Arc::new(sink),
                Err(hr) => return hr,
            };
            let mut guard = act.sink.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(guard.get_or_insert_with(|| Arc::clone(&sink)))
        }
    };
    com_call_qi(instance.as_ptr(), iid, out)
}

unsafe extern "win64" fn shutdown_activation(this: *mut Activation) -> HRESULT {
    let Some(act) = this.as_ref() else {
        return E_INVALIDARG;
    };
    let cached = act.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(sink) = cached {
        let hr = com_call_slot(sink.as_ptr(), 11, 0, 0, 0);
        if hr != MF_E_SHUTDOWN {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn detach_activation(_this: *mut Activation) -> HRESULT {
    // Tested by Wine dlls/mf/tests/mf.c::test_sar. The same instance must
    // remain available to subsequent calls to ActivateObject.
    E_NOTIMPL
}

pub unsafe extern "win64" fn MFCreateAudioRendererActivate(out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static TABLE: OnceLock<[usize; 36]> = OnceLock::new();
    let vtbl = TABLE.get_or_init(|| {
        let mut slots = [0usize; 36];
        slots[..33].copy_from_slice(&fill_attr_slots::<Activation>(
            activate_qi as *const () as usize,
        ));
        slots[33] = activate as *const () as usize;
        slots[34] = shutdown_activation as *const () as usize;
        slots[35] = detach_activation as *const () as usize;
        register_vtable(slots)
    });
    let obj = Box::new(Activation {
        attrs: AttrHeader {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        sink: Mutex::new(None),
    });
    store(out, Box::into_raw(obj).cast())
}

#[cfg(test)]
mod tests;
