//! Deliver queued, interleaved float samples to a WASAPI render client.
//! Based on Wine 12.0-rc2 dlls/mf/sar.c (Copyright 2019 Nikolay Sivov for
//! CodeWeavers, LGPL-2.1-or-later). Each renderer owns its own queue.
//!
//! The queue mutex serializes the local WASAPI client start/stop, reset,
//! padding queries and buffer locks. Calls on guest samples, presentation
//! clocks, event callbacks and PROPVARIANT objects always run outside it.

use super::client::{Client, Config};
use super::{checked, Hr, Object};
use crate::com::{com_call_slot, com_call_slot_raw, ComPtr, Guid};
use crate::misc::mf::{
    ME_ERROR, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_REQUEST_SAMPLE,
    ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mferror::{
    MF_E_INVALIDREQUEST, MF_E_INVALID_STATE_TRANSITION, MF_E_INVALID_TIMESTAMP, MF_E_NOTACCEPTING,
    MF_E_NOT_INITIALIZED, MF_E_SHUTDOWN, MF_E_STREAMSINK_REMOVED,
};
use crate::misc::mfplat::MFCreateEventQueue;
use crate::misc::ole32::{PropVariantClear, PropVariantCopy};
use crate::types::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::VecDeque;
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;
const PREROLLED: u32 = 307;
const RUNNING: u32 = 1;
const STOPPED: u32 = 2;
const PAUSED: u32 = 3;
const CURRENT_POSITION: i64 = i64::MAX;
const HNS: i128 = 10_000_000;

struct Marker([u8; 24]);

impl Marker {
    unsafe fn copy(context: *const u8) -> Hr<Self> {
        let mut saved = Self([0; 24]);
        if !context.is_null() {
            checked(PropVariantCopy(saved.0.as_mut_ptr(), context))?;
        }
        Ok(saved)
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        unsafe { PropVariantClear(self.0.as_mut_ptr()) };
    }
}

struct Samples {
    pts: i64,
    data: Vec<f32>,
    channels: usize,
    cursor: f64,
}

impl Samples {
    // Copy a single sample under IMFMediaBuffer::Lock. The render worker
    // never dereferences a caller buffer after ProcessSample returns.
    unsafe fn read(sample: Object, channels: usize) -> Hr<Self> {
        let mut count = 0u32;
        checked(com_call_slot(sample, 39, addr_of_mut!(count) as u64, 0, 0))?;
        if count == 0 {
            return Err(E_INVALIDARG);
        }
        let mut pts = 0i64;
        if com_call_slot(sample, 35, addr_of_mut!(pts) as u64, 0, 0) < 0 {
            return Err(MF_E_INVALID_TIMESTAMP);
        }
        let mut raw = null_mut();
        checked(com_call_slot(sample, 41, addr_of_mut!(raw) as u64, 0, 0))?;
        let buffer = ComPtr::from_raw(raw).ok_or(E_FAIL)?;
        let mut bytes: *const u8 = null();
        let mut size = 0u32;
        let mut capacity = 0u32;
        checked(com_call_slot(
            buffer.as_ptr(),
            3,
            addr_of_mut!(bytes) as u64,
            addr_of_mut!(capacity) as u64,
            addr_of_mut!(size) as u64,
        ))?;
        let result = (|| {
            let len = size as usize;
            if bytes.is_null() || size > capacity || len == 0 || len % (channels * 4) != 0 {
                return Err(E_INVALIDARG);
            }
            let mut data: Vec<f32> = Vec::new();
            data.try_reserve_exact(len / 4).map_err(|_| E_OUTOFMEMORY)?;
            std::ptr::copy_nonoverlapping(bytes, data.as_mut_ptr().cast::<u8>(), len);
            data.set_len(len / 4);
            Ok(Self {
                pts,
                data,
                channels,
                cursor: 0.0,
            })
        })();
        checked(com_call_slot(buffer.as_ptr(), 4, 0, 0, 0))?;
        result
    }

    fn frames(&self) -> usize {
        self.data.len() / self.channels
    }

    fn remaining(&self) -> usize {
        self.frames().saturating_sub(self.cursor as usize)
    }

    fn skip_to(&mut self, pts: i64, rate: u32) {
        let delta = (i128::from(pts) - i128::from(self.pts)).max(0);
        let n = (delta * i128::from(rate) / HNS).min(self.frames() as i128);
        self.cursor = self.cursor.max(n as f64);
    }

    // Interpolate each channel independently. Keep the fractional source
    // position across partial WASAPI writes and mid-sample rate changes.
    fn frame_block(&self, space: u32, rate: f32, scratch: &mut Vec<f32>) -> Hr<f64> {
        scratch.clear();
        let count = usize::min(
            space as usize,
            ((self.frames() as f64 - self.cursor) / f64::from(rate)).ceil() as usize,
        );
        scratch
            .try_reserve(count.checked_mul(self.channels).ok_or(E_OUTOFMEMORY)?)
            .map_err(|_| E_OUTOFMEMORY)?;
        let mut at = self.cursor;
        for _ in 0..count {
            let frame = at as usize;
            if frame >= self.frames() {
                break;
            }
            let next = (frame + 1).min(self.frames() - 1);
            let frac = (at - frame as f64) as f32;
            for ch in 0..self.channels {
                let a = self.data[frame * self.channels + ch];
                let b = self.data[next * self.channels + ch];
                scratch.push(if frac == 0.0 { a } else { a + (b - a) * frac });
            }
            at += f64::from(rate);
        }
        Ok(at.min(self.frames() as f64))
    }
}

enum Packet {
    Data(Samples),
    Marker(Marker),
}

#[derive(Default)]
struct Anchor {
    time: i64,
    position: u64,
    minimum: Option<i64>,
}

impl Anchor {
    fn at(&self, client: &Client, rate: f32, pos: u64) -> i64 {
        let delta = (i128::from(pos) - i128::from(self.position)) * HNS;
        let ticks = (delta as f64 * f64::from(rate) / client.frequency as f64) as i64;
        let time = self.time.saturating_add(ticks);
        self.minimum.map_or(time, |min| min.max(time))
    }
}

pub(super) struct Presentation {
    pub clock: Arc<ComPtr>,
    pub attached: bool,
}

pub(super) struct State {
    pub shutdown: bool,
    pub current: Option<Arc<ComPtr>>,
    pub client: Option<Arc<Client>>,
    pub status: u32,
    pub rate: f32,
    pub presentation: Option<Presentation>,
    pub setting_clock: bool,
    negotiating: bool,
    generation: u64,
    packets: VecDeque<Packet>,
    queued_frames: usize,
    outstanding: u32,
    prerolled: bool,
    seek: Option<i64>,
    anchor: Anchor,
}

impl State {
    fn take_pending(&mut self) -> VecDeque<Packet> {
        self.generation = self.generation.wrapping_add(1);
        self.queued_frames = 0;
        self.prerolled = false;
        self.outstanding = 0;
        std::mem::take(&mut self.packets)
    }

    fn request_count(&mut self, initial: bool) -> u32 {
        if self.shutdown || self.client.is_none() || self.status != RUNNING && !self.prerolled {
            return 0;
        }
        let want: u32 = if initial {
            2
        } else if self.queued_frames < self.client.as_ref().unwrap().capacity as usize {
            1
        } else {
            0
        };
        let count = want.saturating_sub(self.outstanding);
        self.outstanding += count;
        count
    }
}

struct Worker {
    ready: Mutex<(bool, bool)>, // (new data or command, exit requested)
    changed: Condvar,
}

impl Worker {
    fn signal(&self, stop: bool) {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        ready.0 = true;
        ready.1 |= stop;
        self.changed.notify_one();
    }

    fn run(&self, core: Weak<Core>) {
        let mut scratch = Vec::new();
        let mut more = false;
        loop {
            let mut flags = self.ready.lock().unwrap_or_else(|e| e.into_inner());
            if !flags.0 {
                if more {
                    flags = self
                        .changed
                        .wait_timeout_while(flags, Duration::from_millis(3), |f| !f.0)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                } else {
                    flags = self
                        .changed
                        .wait_while(flags, |f| !f.0)
                        .unwrap_or_else(|e| e.into_inner());
                }
            }
            if flags.1 {
                return;
            }
            flags.0 = false;
            drop(flags);
            let Some(core) = core.upgrade() else {
                return;
            };
            more = core.render(&mut scratch);
        }
    }
}

pub(super) struct Core {
    pub config: Config,
    pub preferred: ComPtr,
    pub sink_queue: ComPtr,
    pub stream_queue: ComPtr,
    state: Mutex<State>,
    worker: Arc<Worker>,
}

impl Drop for Core {
    fn drop(&mut self) {
        self.worker.signal(true);
    }
}

impl Core {
    pub(super) unsafe fn new(config: Config) -> Hr<Arc<Self>> {
        unsafe fn event_queue() -> Hr<ComPtr> {
            let mut out = null_mut();
            checked(MFCreateEventQueue(&mut out))?;
            ComPtr::from_raw(out).ok_or(E_FAIL)
        }
        let preferred = config.preferred_type()?;
        let worker = Arc::new(Worker {
            ready: Mutex::new((false, false)),
            changed: Condvar::new(),
        });
        let core = Arc::new(Self {
            config,
            preferred,
            sink_queue: event_queue()?,
            stream_queue: event_queue()?,
            state: Mutex::new(State {
                shutdown: false,
                current: None,
                client: None,
                status: 0,
                rate: 1.0,
                presentation: None,
                setting_clock: false,
                negotiating: false,
                generation: 0,
                packets: VecDeque::new(),
                queued_frames: 0,
                outstanding: 0,
                prerolled: false,
                seek: None,
                anchor: Anchor::default(),
            }),
            worker: worker.clone(),
        });
        let weak = Arc::downgrade(&core);
        std::thread::Builder::new()
            .name("MF audio renderer".into())
            .spawn(move || worker.run(weak))
            .map_err(|_| E_OUTOFMEMORY)?;
        Ok(core)
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn client(&self) -> Hr<Arc<Client>> {
        let state = self.lock();
        if state.shutdown {
            return Err(MF_E_SHUTDOWN);
        }
        state.client.clone().ok_or(MF_E_NOT_INITIALIZED)
    }

    pub(super) unsafe fn set_type(&self, media: Object) -> Hr<()> {
        if self.lock().shutdown {
            return Err(MF_E_STREAMSINK_REMOVED);
        }
        self.config.supports(media)?;
        let current = Arc::new(ComPtr::retain(media).ok_or(E_POINTER)?);
        let reuse = {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_STREAMSINK_REMOVED);
            }
            if state.negotiating {
                return Err(MF_E_INVALIDREQUEST);
            }
            // IsMediaTypeSupported accepts only the immutable endpoint format.
            // The same client can service every compatible media type.
            if state.client.is_some() {
                Some(state.current.replace(Arc::clone(&current)))
            } else {
                state.negotiating = true;
                None
            }
        };
        if reuse.is_some() {
            return Ok(());
        }
        let result = Client::open(&self.config);
        let mut state = self.lock();
        state.negotiating = false;
        if state.shutdown {
            return Err(MF_E_STREAMSINK_REMOVED);
        }
        state.client = Some(Arc::new(result?));
        state.current = Some(current);
        Ok(())
    }

    fn send(&self, kind: u32, status: HRESULT, context: *const u8) -> HRESULT {
        unsafe {
            com_call_slot_raw(
                self.stream_queue.as_ptr(),
                7,
                &[
                    kind as u64,
                    &Guid::ZERO as *const Guid as u64,
                    status as u32 as u64,
                    context as u64,
                ],
            )
            .map_or(E_FAIL, |hr| hr as HRESULT)
        }
    }

    fn request(&self, count: u32) {
        for _ in 0..count {
            if self.send(ME_STREAM_SINK_REQUEST_SAMPLE, S_OK, null()) < 0 {
                let mut state = self.lock();
                state.outstanding = state.outstanding.saturating_sub(1);
            }
        }
    }

    fn discard(&self, packets: VecDeque<Packet>) {
        for item in packets {
            if let Packet::Marker(context) = item {
                self.send(ME_STREAM_SINK_MARKER, E_ABORT, context.0.as_ptr());
            }
        }
    }

    pub(super) fn preroll(&self, start: i64) -> HRESULT {
        let requests = {
            let mut state = self.lock();
            if state.shutdown {
                return MF_E_SHUTDOWN;
            }
            if state.client.is_none() {
                return MF_E_NOT_INITIALIZED;
            }
            state.seek = Some(start);
            state.prerolled = true;
            state.request_count(true)
        };
        self.request(requests);
        self.send(PREROLLED, S_OK, null())
    }

    pub(super) fn start(&self, position: i64) -> Hr<()> {
        let (requests, result) = {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_SHUTDOWN);
            }
            let result = (|| {
                let client = state.client.clone().ok_or(MF_E_NOT_INITIALIZED)?;
                // Windows accepts both restart from stopped and repeated
                // restart while running. Only the first starts WASAPI.
                if state.status != RUNNING {
                    client.start()?;
                }
                if position != CURRENT_POSITION {
                    state.seek = Some(position);
                    state.anchor = Anchor {
                        time: position,
                        position: client.position()?.0,
                        minimum: Some(position),
                    };
                }
                state.status = RUNNING;
                state.prerolled = false;
                Ok(())
            })();
            let requests = if result.is_ok() {
                state.request_count(true)
            } else {
                0
            };
            (requests, result)
        };
        self.send(ME_STREAM_SINK_STARTED, result.err().unwrap_or(S_OK), null());
        self.request(requests);
        self.worker.signal(false);
        result
    }

    pub(super) fn stop(&self, pause: bool) -> Hr<()> {
        let mut pending = VecDeque::new();
        let result = {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_SHUTDOWN);
            }
            if pause && state.status != RUNNING {
                return Err(MF_E_INVALID_STATE_TRANSITION);
            }
            (|| {
                let client = state.client.clone().ok_or(MF_E_NOT_INITIALIZED)?;
                if state.status == RUNNING || !pause {
                    client.stop(!pause)?;
                }
                if pause {
                    state.status = PAUSED;
                } else {
                    state.status = STOPPED;
                    state.anchor = Anchor::default();
                    state.seek = None;
                    pending = state.take_pending();
                }
                Ok(())
            })()
        };
        self.discard(pending);
        let kind = if pause {
            ME_STREAM_SINK_PAUSED
        } else {
            ME_STREAM_SINK_STOPPED
        };
        self.send(kind, result.err().unwrap_or(S_OK), null());
        result
    }

    pub(super) fn clock(&self) -> Hr<(i64, i64)> {
        let state = self.lock();
        if state.shutdown {
            return Err(MF_E_SHUTDOWN);
        }
        let client = state.client.as_ref().ok_or(MF_E_NOT_INITIALIZED)?;
        let (position, qpc) = client.position()?;
        Ok((state.anchor.at(client, state.rate, position), qpc))
    }

    pub(super) fn set_rate(&self, rate: f32) -> Hr<()> {
        let mut state = self.lock();
        if state.shutdown {
            return Err(MF_E_SHUTDOWN);
        }
        let client = state.client.as_ref().ok_or(MF_E_NOT_INITIALIZED)?;
        let (position, _) = client.position()?;
        let time = state.anchor.at(client, state.rate, position);
        state.anchor = Anchor {
            time,
            position,
            minimum: None,
        };
        state.rate = rate;
        drop(state);
        self.send(304, S_OK, null()); // MEStreamSinkRateChanged
        Ok(())
    }

    pub(super) unsafe fn submit(&self, sample: Object) -> Hr<()> {
        if sample.is_null() {
            return Err(E_POINTER);
        }
        let generation = {
            let state = self.lock();
            if state.shutdown {
                return Err(MF_E_STREAMSINK_REMOVED);
            }
            let client = state.client.as_ref().ok_or(MF_E_NOT_INITIALIZED)?;
            if state.queued_frames >= client.capacity as usize * 4 {
                return Err(MF_E_NOTACCEPTING);
            }
            state.generation
        };
        let mut data = Samples::read(sample, usize::from(self.config.format.channels))?;
        let requests = {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_STREAMSINK_REMOVED);
            }
            if generation != state.generation {
                return Err(MF_E_INVALIDREQUEST);
            }
            state.outstanding = state.outstanding.saturating_sub(1);
            if let Some(seek) = state.seek {
                data.skip_to(seek, self.config.format.rate);
            }
            if data.remaining() != 0 {
                state.seek = None;
                state.queued_frames = state
                    .queued_frames
                    .checked_add(data.remaining())
                    .ok_or(E_OUTOFMEMORY)?;
                state.packets.push_back(Packet::Data(data));
            }
            state.request_count(false)
        };
        self.request(requests);
        self.worker.signal(false);
        Ok(())
    }

    pub(super) unsafe fn marker(&self, context: *const u8) -> Hr<()> {
        let marker = Marker::copy(context)?;
        let mut state = self.lock();
        if state.shutdown {
            return Err(MF_E_STREAMSINK_REMOVED);
        }
        if state.packets.is_empty() {
            drop(state);
            return checked(self.send(ME_STREAM_SINK_MARKER, S_OK, marker.0.as_ptr()));
        }
        state.packets.push_back(Packet::Marker(marker));
        drop(state);
        self.worker.signal(false);
        Ok(())
    }

    pub(super) fn flush(&self) -> Hr<()> {
        let (pending, result) = {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_STREAMSINK_REMOVED);
            }
            let result = if let Some(client) = state.client.as_ref() {
                client.stop(true).and_then(|_| {
                    if state.status == RUNNING {
                        client.start()
                    } else {
                        Ok(())
                    }
                })
            } else {
                Ok(())
            };
            state.anchor = Anchor::default();
            state.seek = None;
            // Outstanding MEStreamSinkRequestSample events remain the
            // caller's responsibility across Flush and a new OnClockStart.
            // See Wine 12.0-rc2 dlls/mf/tests/mf.c test_sar.
            let outstanding = state.outstanding;
            let pending = state.take_pending();
            state.outstanding = outstanding;
            (pending, result)
        };
        self.discard(pending);
        result
    }

    pub(super) fn shutdown(&self) -> Hr<Option<Presentation>> {
        let (pending, client, current, presentation) = {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_SHUTDOWN);
            }
            state.shutdown = true;
            (
                state.take_pending(),
                state.client.take(),
                state.current.take(),
                state.presentation.take(),
            )
        };
        self.worker.signal(true);
        if let Some(client) = client {
            let _ = client.stop(true);
        }
        self.discard(pending);
        drop(current);
        unsafe {
            com_call_slot(self.stream_queue.as_ptr(), 9, 0, 0, 0);
            com_call_slot(self.sink_queue.as_ptr(), 9, 0, 0, 0);
        }
        Ok(presentation)
    }

    fn render(&self, scratch: &mut Vec<f32>) -> bool {
        loop {
            let mut state = self.lock();
            if state.shutdown || state.status != RUNNING {
                return false;
            }
            let Some(client) = state.client.clone() else {
                return false;
            };
            let Some(packet) = state.packets.pop_front() else {
                return false;
            };
            let mut sample = match packet {
                Packet::Marker(marker) => {
                    drop(state);
                    self.send(ME_STREAM_SINK_MARKER, S_OK, marker.0.as_ptr());
                    continue;
                }
                Packet::Data(sample) => sample,
            };
            let step = (|| -> Hr<bool> {
                let (space, tail) = client.space()?;
                if space == 0 {
                    return Ok(false);
                }
                let next = sample.frame_block(space, state.rate, scratch)?;
                client.submit(scratch)?;
                let frame_time =
                    (sample.cursor * HNS as f64 / f64::from(client.format.rate)) as i64;
                state.anchor = Anchor {
                    time: sample.pts.saturating_add(frame_time),
                    position: tail,
                    minimum: state.anchor.minimum,
                };
                let before = sample.remaining();
                sample.cursor = next;
                state.queued_frames = state
                    .queued_frames
                    .saturating_sub(before - sample.remaining());
                Ok(true)
            })();
            match step {
                Err(hr) => {
                    state.status = STOPPED;
                    let pending = state.take_pending();
                    let _ = client.stop(true);
                    drop(state);
                    self.discard(pending);
                    self.send(ME_ERROR, hr, null());
                    return false;
                }
                Ok(false) => {
                    state.packets.push_front(Packet::Data(sample));
                    return true;
                }
                Ok(true) => {
                    if sample.remaining() > 0 {
                        state.packets.push_front(Packet::Data(sample));
                    }
                    let requests = state.request_count(false);
                    drop(state);
                    self.request(requests);
                }
            }
        }
    }
}
