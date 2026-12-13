//! IMFSinkWriterEx for an existing IMFMediaSink. Adapted from Wine 12.0-rc2
//! dlls/mfreadwrite/writer.c, Copyright 2020 Nikolay Sivov for CodeWeavers,
//! LGPL-2.1-or-later. The caller remains responsible for IMFMediaSink::Shutdown.
//!
//! Keep guest COM references behind Arc while state is locked. The queue,
//! event and finalization paths all release the mutex before entering a sink.

mod convert;
mod events;

use super::*;
use crate::com::{
    com_add_ref, com_call_qi, com_call_slot, com_call_slot_raw, com_release, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, ComPtr,
};
use crate::misc::mf::source_reader::MFT_CATEGORY_AUDIO_EFFECT;
use crate::misc::mf::{
    check_hr, receive_com, IID_IMFPresentationTimeSource, MFCreatePresentationClock, MFGetService,
    MEDIASINK_RATELESS,
};
use crate::misc::mfplat::{
    MFCreateSystemTimeSource, MF_E_INVALIDINDEX, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST,
    MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_OK};
use convert::Converter;
use std::collections::{HashMap, VecDeque};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;
type Stats = MfSinkWriterStatistics;
type Interface = ComObj<Handle>;

const DEFAULT_MARKER: u32 = 0;
const END_SEGMENT: u32 = 1;
const TICK: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Starting,
    Writing,
    Finishing,
    Completing,
    Finished,
}

struct Packet {
    sample: ComPtr,
    bytes: u32,
    timestamp: i64,
}

impl Packet {
    unsafe fn new(sample: ComPtr) -> Hr<Self> {
        let mut bytes = 0u32;
        check_hr(com_call_slot(
            sample.as_ptr(),
            45,
            &mut bytes as *mut _ as u64,
            0,
            0,
        ))?;
        if bytes == 0 {
            return Err(E_INVALIDARG);
        }
        let mut timestamp = 0i64;
        let _ = com_call_slot(sample.as_ptr(), 35, &mut timestamp as *mut _ as u64, 0, 0);
        Ok(Self {
            sample,
            bytes,
            timestamp,
        })
    }
}

#[derive(Clone, Copy)]
enum Action {
    User(usize),
    Final,
}

enum Item {
    Data(Packet),
    Marker {
        kind: u32,
        timestamp: i64,
        action: Option<Action>,
    },
}

struct Stream {
    sink: Arc<ComPtr>,
    id: u32,
    default_type: bool,
    converter: Option<Arc<Converter>>,
    queue: VecDeque<Item>,
    markers: HashMap<u64, Action>,
    pumping: bool,
    stats: Stats,
}

fn empty_stats() -> Stats {
    Stats {
        cb: std::mem::size_of::<Stats>() as u32,
        ..Stats::default()
    }
}

unsafe fn type_handler(stream: &ComPtr) -> Hr<ComPtr> {
    receive_com(|p| com_call_slot(stream.as_ptr(), 9, p as u64, 0, 0))
}

unsafe fn current_type(handler: &ComPtr) -> Hr<ComPtr> {
    receive_com(|p| com_call_slot(handler.as_ptr(), 7, p as u64, 0, 0))
}

impl Stream {
    unsafe fn open(sink: ComPtr) -> Hr<Self> {
        let mut id = 0u32;
        check_hr(com_call_slot(
            sink.as_ptr(),
            8,
            &mut id as *mut _ as u64,
            0,
            0,
        ))?;
        let handler = type_handler(&sink)?;
        let default_type = match current_type(&handler) {
            Ok(_) => false,
            Err(MF_E_NOT_INITIALIZED) => {
                let first = receive_com(|p| com_call_slot(handler.as_ptr(), 5, 0, p as u64, 0))?;
                check_hr(com_call_slot(
                    handler.as_ptr(),
                    6,
                    first.as_ptr() as u64,
                    0,
                    0,
                ))?;
                true
            }
            Err(hr) => return Err(hr),
        };
        Ok(Self {
            sink: Arc::new(sink),
            id,
            default_type,
            converter: None,
            queue: VecDeque::new(),
            markers: HashMap::new(),
            pumping: false,
            stats: empty_stats(),
        })
    }
}

struct State {
    phase: Phase,
    status: HRESULT,
    streams: Vec<Stream>,
    stats: Stats,
    clock: Option<ComPtr>,
    remaining: usize,
    // A submitted asynchronous Finalize owns the writer until OnFinalize.
    final_reference: Option<Arc<Writer>>,
}

impl State {
    fn require(&self, phase: Phase) -> Hr<()> {
        check_hr(self.status)?;
        if self.phase != phase {
            Err(MF_E_INVALIDREQUEST)
        } else {
            Ok(())
        }
    }

    fn stream(&self, index: u32) -> Hr<&Stream> {
        self.streams
            .get(index as usize)
            .ok_or(MF_E_INVALIDSTREAMNUMBER)
    }

    fn record(&mut self, index: usize, update: impl Fn(&mut Stats)) {
        update(&mut self.stats);
        update(&mut self.streams[index].stats);
    }
}

struct Writer {
    sink: ComPtr,
    callback: Option<ComPtr>,
    auto_finalize: bool,
    disable_converters: bool,
    rateless: bool,
    modifying: AtomicBool,
    next_marker: AtomicU64,
    state: Mutex<State>,
    done: Condvar,
}

struct Handle(Arc<Writer>);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0.auto_finalize && self.0.lock().phase == Phase::Writing {
            unsafe {
                let _ = self.0.finalize();
            }
        }
    }
}

struct Mutation<'a>(&'a AtomicBool);
impl Drop for Mutation<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A presentation clock can retain the sink as a clock-state listener.
        // Detach it even if the application released the writer before Finalize.
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(clock) = state.clock.take() {
            unsafe {
                let _ = detach_clock(&self.sink, clock);
            }
        }
    }
}

unsafe fn detach_clock(sink: &ComPtr, clock: ComPtr) -> Hr<()> {
    let stop = com_call_slot(clock.as_ptr(), 14, 0, 0, 0);
    let detach = com_call_slot(sink.as_ptr(), 9, 0, 0, 0);
    check_hr(stop)?;
    check_hr(detach)
}

impl Writer {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mutation(&self) -> Hr<Mutation<'_>> {
        self.modifying
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| MF_E_NOTACCEPTING)?;
        Ok(Mutation(&self.modifying))
    }

    unsafe fn add(&self, mt: Object, index: *mut u32) -> Hr<()> {
        if mt.is_null() {
            return Err(E_INVALIDARG);
        }
        if index.is_null() {
            return Err(E_POINTER);
        }
        let _guard = self.mutation()?;
        let id = {
            let mut st = self.lock();
            st.require(Phase::Ready)?;
            st.streams.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            st.streams
                .iter()
                .map(|s| s.id)
                .max()
                .unwrap_or_default()
                .checked_add(1)
                .ok_or(E_INVALIDARG)?
        };
        let stream =
            receive_com(|p| com_call_slot(self.sink.as_ptr(), 4, id as u64, mt as u64, p as u64))?;
        match Stream::open(stream) {
            Ok(stream) => {
                let mut st = self.lock();
                index.write_unaligned(st.streams.len() as u32);
                st.streams.push(stream);
                Ok(())
            }
            Err(hr) => {
                let _ = com_call_slot(self.sink.as_ptr(), 5, id as u64, 0, 0);
                Err(hr)
            }
        }
    }

    unsafe fn set_input(self: &Arc<Self>, index: u32, mt: Object, parameters: Object) -> Hr<()> {
        if mt.is_null() {
            return Err(E_INVALIDARG);
        }
        let guard = self.mutation()?;
        let (stream, default_type, running, previous) = {
            let st = self.lock();
            let s = st.stream(index)?;
            check_hr(st.status)?;
            if !matches!(st.phase, Phase::Ready | Phase::Writing) {
                return Err(MF_E_INVALIDREQUEST);
            }
            if s.pumping || !s.queue.is_empty() {
                return Err(MF_E_NOTACCEPTING);
            }
            (
                s.sink.clone(),
                s.default_type,
                st.phase == Phase::Writing,
                s.converter.clone(),
            )
        };
        let handler = type_handler(&stream)?;
        let converter = if default_type && com_call_slot(handler.as_ptr(), 6, mt as u64, 0, 0) >= 0
        {
            None
        } else {
            let current = current_type(&handler)?;
            Converter::negotiate(
                mt,
                current.as_ptr(),
                handler.as_ptr(),
                self.disable_converters,
                parameters,
            )?
        };
        if running {
            if let Some(convert) = &converter {
                convert.start()?;
            }
            // Validate and start the replacement before disturbing a working
            // encoder. Commit delayed output from the previous input type
            // ahead of any packets submitted using the new type.
            if let Some(convert) = &previous {
                self.enqueue(index as usize, convert.drain()?)?;
            }
        }
        let old = {
            let mut st = self.lock();
            let s = &mut st.streams[index as usize];
            s.default_type = false;
            std::mem::replace(&mut s.converter, converter)
        };
        drop(old);
        drop(guard);
        if running && previous.is_some() {
            self.pump(index as usize)?;
        }
        Ok(())
    }

    unsafe fn begin(self: &Arc<Self>) -> Hr<()> {
        let _guard = self.mutation()?;
        let count = {
            let st = self.lock();
            st.require(Phase::Ready)?;
            if st.streams.is_empty() {
                return Err(MF_E_INVALIDREQUEST);
            }
            st.streams.len()
        };
        let clock = receive_com(|p| MFCreatePresentationClock(p))?;
        let source = self
            .sink
            .query_interface(&IID_IMFPresentationTimeSource)
            .or_else(|_| receive_com(|p| MFCreateSystemTimeSource(p)))?;
        check_hr(com_call_slot(
            clock.as_ptr(),
            8,
            source.as_ptr() as u64,
            0,
            0,
        ))?;
        check_hr(com_call_slot(
            self.sink.as_ptr(),
            9,
            clock.as_ptr() as u64,
            0,
            0,
        ))?;
        self.lock().phase = Phase::Starting;
        let startup = (|| {
            for index in 0..count {
                let converter = self.lock().streams[index].converter.clone();
                if let Some(convert) = converter {
                    convert.start()?;
                }
                events::subscribe(self, index)?;
            }
            check_hr(com_call_slot(clock.as_ptr(), 13, 0, 0, 0))
        })();
        if let Err(hr) = startup {
            self.lock().phase = Phase::Finished;
            let _ = com_call_slot(self.sink.as_ptr(), 9, 0, 0, 0);
            return Err(hr);
        }
        let mut st = self.lock();
        st.clock = Some(clock);
        st.phase = Phase::Writing;
        check_hr(st.status)
    }

    unsafe fn write(self: &Arc<Self>, index: u32, sample: Object) -> Hr<()> {
        if sample.is_null() {
            return Err(E_INVALIDARG);
        }
        let guard = self.mutation()?;
        let converter = {
            let st = self.lock();
            st.require(Phase::Writing)?;
            st.stream(index)?.converter.clone()
        };
        let packet = Packet::new(ComPtr::retain(sample).ok_or(E_POINTER)?)?;
        let timestamp = packet.timestamp;
        let packets = if let Some(convert) = &converter {
            convert.submit(sample)?
        } else {
            vec![packet]
        };
        let index = index as usize;
        self.enqueue(index, packets)?;
        self.lock().record(index, |stats| {
            stats.ll_last_timestamp_received = timestamp;
            stats.qw_num_samples_received = stats.qw_num_samples_received.saturating_add(1);
        });
        drop(guard);
        self.pump(index)
    }

    fn enqueue(&self, index: usize, packets: Vec<Packet>) -> Hr<()> {
        let bytes = packets
            .iter()
            .try_fold(0u32, |n, p| n.checked_add(p.bytes))
            .ok_or(E_OUTOFMEMORY)?;
        let mut st = self.lock();
        if st.stats.dw_byte_count_queued.checked_add(bytes).is_none() {
            return Err(E_OUTOFMEMORY);
        }
        let queue = &mut st.streams[index].queue;
        queue
            .try_reserve(packets.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        queue.extend(packets.into_iter().map(Item::Data));
        st.record(index, |s| s.dw_byte_count_queued += bytes);
        Ok(())
    }

    unsafe fn marker(
        self: &Arc<Self>,
        index: usize,
        kind: u32,
        timestamp: i64,
        action: Option<Action>,
    ) -> Hr<()> {
        {
            let mut st = self.lock();
            let queue = &mut st.streams[index].queue;
            queue.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            queue.push_back(Item::Marker {
                kind,
                timestamp,
                action,
            });
            if kind == TICK {
                st.record(index, |s| {
                    s.ll_last_stream_tick_received = timestamp;
                    s.qw_num_stream_ticks_received =
                        s.qw_num_stream_ticks_received.saturating_add(1);
                });
            }
        }
        self.pump(index)
    }

    unsafe fn mark(
        self: &Arc<Self>,
        index: u32,
        kind: u32,
        timestamp: i64,
        action: Option<Action>,
    ) -> Hr<()> {
        let _guard = self.mutation()?;
        if kind == DEFAULT_MARKER && self.callback.is_none() {
            return Err(MF_E_INVALIDREQUEST);
        }
        let indices = self.indices(index, kind == END_SEGMENT)?;
        for number in indices {
            self.marker(number, kind, timestamp, action)?;
        }
        Ok(())
    }

    fn indices(&self, index: u32, allow_all: bool) -> Hr<std::ops::Range<usize>> {
        let st = self.lock();
        st.require(Phase::Writing)?;
        if allow_all && index == MF_SINK_WRITER_ALL_STREAMS {
            return Ok(0..st.streams.len());
        }
        st.stream(index)?;
        Ok(index as usize..index as usize + 1)
    }

    unsafe fn flush(&self, index: u32) -> Hr<()> {
        let _guard = self.mutation()?;
        for number in self.indices(index, true)? {
            let (sink, converter, queue) = {
                let mut st = self.lock();
                let stream = &mut st.streams[number];
                if stream.pumping {
                    return Err(MF_E_NOTACCEPTING);
                }
                let queued = stream.stats.dw_byte_count_queued;
                stream.markers.clear();
                let parts = (
                    stream.sink.clone(),
                    stream.converter.clone(),
                    std::mem::take(&mut stream.queue),
                );
                st.record(number, |s| {
                    s.dw_byte_count_queued = s.dw_byte_count_queued.saturating_sub(queued)
                });
                parts
            };
            drop(queue);
            if let Some(convert) = converter {
                convert.flush()?;
            }
            check_hr(com_call_slot(sink.as_ptr(), 12, 0, 0, 0))?;
        }
        Ok(())
    }

    unsafe fn service(
        &self,
        index: u32,
        service: *const Guid,
        iid: *const Guid,
        out: *mut Object,
    ) -> HRESULT {
        write_null_out(out);
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        let get = |object: &ComPtr| {
            if read_guid(service).unwrap_or(Guid::ZERO) == Guid::ZERO {
                com_call_qi(object.as_ptr(), iid, out)
            } else {
                MFGetService(object.as_ptr(), service, iid, out)
            }
        };
        if index == MF_SINK_WRITER_MEDIASINK {
            return get(&self.sink);
        }
        let (stream, converter) = {
            let st = self.lock();
            let Ok(s) = st.stream(index) else {
                return MF_E_INVALIDSTREAMNUMBER;
            };
            (s.sink.clone(), s.converter.clone())
        };
        if let Some(convert) = converter {
            let hr = get(&convert.object);
            if hr >= 0 {
                return hr;
            }
        }
        get(&stream)
    }

    unsafe fn statistics(&self, index: u32, out: *mut Stats) -> Hr<()> {
        if out.is_null() {
            return Err(E_POINTER);
        }
        if out.cast::<u32>().read_unaligned() as usize != std::mem::size_of::<Stats>() {
            return Err(E_INVALIDARG);
        }
        let st = self.lock();
        check_hr(st.status)?;
        let stats = if index == MF_SINK_WRITER_ALL_STREAMS {
            st.stats
        } else {
            st.stream(index)?.stats
        };
        out.write_unaligned(stats);
        Ok(())
    }
}

unsafe fn owner(this: *mut Interface) -> Arc<Writer> {
    Interface::inner(this).0.clone()
}

fn status(result: Hr<()>) -> HRESULT {
    result.err().unwrap_or(S_OK)
}

unsafe extern "win64" fn query(
    this: *mut Interface,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFSinkWriter, IID_IMFSinkWriterEx])
}

unsafe extern "win64" fn add_stream(this: *mut Interface, mt: Object, index: *mut u32) -> HRESULT {
    status(owner(this).add(mt, index))
}

unsafe extern "win64" fn set_input(
    this: *mut Interface,
    index: u32,
    mt: Object,
    parameters: Object,
) -> HRESULT {
    status(owner(this).set_input(index, mt, parameters))
}

unsafe extern "win64" fn begin(this: *mut Interface) -> HRESULT {
    status(owner(this).begin())
}

unsafe extern "win64" fn write(this: *mut Interface, index: u32, sample: Object) -> HRESULT {
    status(owner(this).write(index, sample))
}

unsafe extern "win64" fn tick(this: *mut Interface, index: u32, timestamp: i64) -> HRESULT {
    status(owner(this).mark(index, TICK, timestamp, None))
}

unsafe extern "win64" fn marker(this: *mut Interface, index: u32, context: Object) -> HRESULT {
    status(owner(this).mark(
        index,
        DEFAULT_MARKER,
        0,
        Some(Action::User(context as usize)),
    ))
}

unsafe extern "win64" fn end_segment(this: *mut Interface, index: u32) -> HRESULT {
    status(owner(this).mark(index, END_SEGMENT, 0, None))
}

unsafe extern "win64" fn flush(this: *mut Interface, index: u32) -> HRESULT {
    status(owner(this).flush(index))
}

unsafe extern "win64" fn finalize(this: *mut Interface) -> HRESULT {
    status(owner(this).finalize())
}

unsafe extern "win64" fn service(
    this: *mut Interface,
    index: u32,
    guid: *const Guid,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    owner(this).service(index, guid, iid, out)
}

unsafe extern "win64" fn statistics(this: *mut Interface, index: u32, out: *mut Stats) -> HRESULT {
    status(owner(this).statistics(index, out))
}

unsafe extern "win64" fn transform(
    this: *mut Interface,
    index: u32,
    number: u32,
    category: *mut Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let writer = owner(this);
    let convert = {
        let st = writer.lock();
        let Ok(stream) = st.stream(index) else {
            return MF_E_INVALIDSTREAMNUMBER;
        };
        stream.converter.clone()
    };
    let Some(convert) = convert.filter(|_| number == 0) else {
        return MF_E_INVALIDINDEX;
    };
    if !category.is_null() {
        category.write_unaligned(convert.category);
    }
    out.write_unaligned(convert.object.clone().into_raw());
    S_OK
}

unsafe fn open(sink: Object, attrs: Object) -> Hr<Arc<Writer>> {
    let sink = ComPtr::retain(sink).ok_or(E_INVALIDARG)?;
    let mut characteristics = 0u32;
    check_hr(com_call_slot(
        sink.as_ptr(),
        3,
        &mut characteristics as *mut _ as u64,
        0,
        0,
    ))?;
    let mut count = 0u32;
    check_hr(com_call_slot(
        sink.as_ptr(),
        6,
        &mut count as *mut _ as u64,
        0,
        0,
    ))?;
    let mut streams = Vec::new();
    for index in 0..count {
        streams.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let stream = receive_com(|p| com_call_slot(sink.as_ptr(), 7, index as u64, p as u64, 0))?;
        streams.push(Stream::open(stream)?);
    }
    let mut callback = None;
    let mut auto_finalize = 0u32;
    let mut disable_converters = 0u32;
    if !attrs.is_null() {
        use crate::misc::mf::source_reader::MF_READWRITE_DISABLE_CONVERTERS;
        callback = receive_com(|p| {
            com_call_slot(
                attrs,
                17,
                &MF_SINK_WRITER_ASYNC_CALLBACK as *const Guid as u64,
                &IID_IMFSinkWriterCallback as *const Guid as u64,
                p as u64,
            )
        })
        .ok();
        let _ = com_call_slot(
            attrs,
            7,
            &MF_READWRITE_ENABLE_AUTOFINALIZE as *const Guid as u64,
            &mut auto_finalize as *mut _ as u64,
            0,
        );
        let _ = com_call_slot(
            attrs,
            7,
            &MF_READWRITE_DISABLE_CONVERTERS as *const Guid as u64,
            &mut disable_converters as *mut _ as u64,
            0,
        );
    }
    Ok(Arc::new(Writer {
        sink,
        callback,
        auto_finalize: auto_finalize != 0,
        disable_converters: disable_converters != 0,
        rateless: characteristics & MEDIASINK_RATELESS != 0,
        modifying: AtomicBool::new(false),
        next_marker: AtomicU64::new(1),
        state: Mutex::new(State {
            phase: Phase::Ready,
            status: S_OK,
            streams,
            stats: empty_stats(),
            clock: None,
            remaining: 0,
            final_reference: None,
        }),
        done: Condvar::new(),
    }))
}

pub(super) unsafe fn create(sink: Object, attrs: Object, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let writer = match open(sink, attrs) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    static VTABLE: OnceLock<[usize; 15]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Handle> as *const () as usize,
            com_release::<Handle> as *const () as usize,
            add_stream as *const () as usize,
            set_input as *const () as usize,
            begin as *const () as usize,
            write as *const () as usize,
            tick as *const () as usize,
            marker as *const () as usize,
            end_segment as *const () as usize,
            flush as *const () as usize,
            finalize as *const () as usize,
            service as *const () as usize,
            statistics as *const () as usize,
            transform as *const () as usize,
        ]
    });
    out.write_unaligned(Interface::new(vtable, Handle(writer)).cast());
    S_OK
}
