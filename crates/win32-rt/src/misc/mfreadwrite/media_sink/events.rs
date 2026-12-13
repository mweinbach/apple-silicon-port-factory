//! Stream event subscriptions, demand-based sample delivery and end markers.
//! Based on the queue semantics of Wine 12.0-rc2 dlls/mfreadwrite/writer.c,
//! Copyright 2020 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later.

use super::*;
use crate::misc::mf::{ME_ERROR, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_REQUEST_SAMPLE};
use crate::misc::mfasfsrcsnk::IID_IMFFinalizableMediaSink;
use crate::misc::mfplat::{IID_IMFAsyncCallback, MFGetSystemTime, MF_E_SHUTDOWN};
use crate::misc::ole32::PropVariantClear;
use crate::types::E_NOINTERFACE;

enum Notification {
    Stream(usize),
    Finalize(ComPtr),
}

struct Listener {
    owner: Weak<Writer>,
    kind: Notification,
}

type Callback = ComObj<Listener>;

unsafe extern "win64" fn query(this: *mut Callback, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn params(
    _this: *mut Callback,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn invoke(this: *mut Callback, result: Object) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    let listener = Callback::inner(this);
    let Some(writer) = listener.owner.upgrade() else {
        return MF_E_SHUTDOWN;
    };
    match &listener.kind {
        Notification::Stream(index) => {
            if let Err(hr) = writer.handle_event(*index, result) {
                writer.fail(hr);
                return hr;
            }
        }
        Notification::Finalize(sink) => {
            let hr = com_call_slot(sink.as_ptr(), 13, result as u64, 0, 0);
            writer.complete(hr);
        }
    }
    S_OK
}

unsafe fn listener(owner: &Arc<Writer>, kind: Notification) -> ComPtr {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Listener> as *const () as usize,
            com_release::<Listener> as *const () as usize,
            params as *const () as usize,
            invoke as *const () as usize,
        ]
    });
    let callback = Callback::new(
        vtable,
        Listener {
            owner: Arc::downgrade(owner),
            kind,
        },
    );
    ComPtr::from_raw(callback.cast()).unwrap()
}

pub(super) unsafe fn subscribe(owner: &Arc<Writer>, index: usize) -> Hr<()> {
    let sink = owner.lock().streams[index].sink.clone();
    let callback = listener(owner, Notification::Stream(index));
    check_hr(com_call_slot(
        sink.as_ptr(),
        4,
        callback.as_ptr() as u64,
        0,
        0,
    ))
}

impl Writer {
    unsafe fn handle_event(self: &Arc<Self>, index: usize, result: Object) -> Hr<()> {
        let sink = self.lock().streams[index].sink.clone();
        let event = receive_com(|p| com_call_slot(sink.as_ptr(), 5, result as u64, p as u64, 0))?;
        let mut kind = 0u32;
        let mut hr = S_OK;
        check_hr(com_call_slot(
            event.as_ptr(),
            33,
            &mut kind as *mut _ as u64,
            0,
            0,
        ))?;
        check_hr(com_call_slot(
            event.as_ptr(),
            35,
            &mut hr as *mut _ as u64,
            0,
            0,
        ))?;
        match kind {
            ME_ERROR => return Err(if hr < 0 { hr } else { E_FAIL }),
            ME_STREAM_SINK_REQUEST_SAMPLE => {
                check_hr(hr)?;
                let when = MFGetSystemTime();
                self.lock().record(index, |stats| {
                    stats.ll_last_sink_sample_request = when;
                    stats.dw_num_outstanding_sink_sample_requests = stats
                        .dw_num_outstanding_sink_sample_requests
                        .saturating_add(1);
                });
                self.pump(index)?;
            }
            ME_STREAM_SINK_MARKER => {
                // A marker context is an opaque ID, never an application pointer.
                // Ignore unrelated markers and notifications from a flushed queue.
                let mut value = [0u64; 3];
                check_hr(com_call_slot(
                    event.as_ptr(),
                    36,
                    value.as_mut_ptr() as u64,
                    0,
                    0,
                ))?;
                let id = (value[0] as u16 == 21).then_some(value[1]); // VT_UI8
                PropVariantClear(value.as_mut_ptr().cast());
                if let Some(id) = id {
                    self.marker_received(index, id, hr)?;
                }
            }
            _ => (),
        }
        let subscribe_again = {
            let st = self.lock();
            matches!(st.phase, Phase::Starting | Phase::Writing)
                || (st.phase == Phase::Finishing && st.remaining != 0)
        };
        if subscribe_again {
            subscribe(self, index)?;
        }
        Ok(())
    }

    unsafe fn marker_received(self: &Arc<Self>, index: usize, id: u64, hr: HRESULT) -> Hr<()> {
        let action = self.lock().streams[index].markers.remove(&id);
        match action {
            Some(Action::User(context)) if hr >= 0 => {
                if let Some(callback) = &self.callback {
                    let _ = com_call_slot(callback.as_ptr(), 4, index as u64, context as u64, 0);
                }
            }
            Some(Action::Final) => {
                check_hr(hr)?;
                let ready = {
                    let mut st = self.lock();
                    if st.phase != Phase::Finishing || st.remaining == 0 {
                        return Ok(());
                    }
                    st.remaining -= 1;
                    st.remaining == 0
                };
                if ready {
                    self.begin_finalize()?;
                }
            }
            _ => (),
        }
        Ok(())
    }

    unsafe fn deliver_marker(
        self: &Arc<Self>,
        index: usize,
        sink: &ComPtr,
        kind: u32,
        timestamp: i64,
        action: Option<Action>,
    ) -> Hr<()> {
        let id = self.next_marker.fetch_add(1, Ordering::Relaxed);
        let value = [20u64, timestamp as u64, 0]; // VT_I8
        let context = [21u64, id, 0]; // VT_UI8
        if let Some(action) = action {
            self.lock().streams[index].markers.insert(id, action);
        }
        let hr = com_call_slot(
            sink.as_ptr(),
            11,
            kind as u64,
            if kind == TICK {
                value.as_ptr() as u64
            } else {
                0
            },
            if action.is_some() {
                context.as_ptr() as u64
            } else {
                0
            },
        );
        // A synchronous rateless sink may implement Finalize directly but
        // omit marker support. Its packets have all been consumed at this point.
        if hr == E_NOTIMPL && self.rateless && matches!(action, Some(Action::Final)) {
            return self.marker_received(index, id, S_OK);
        }
        if hr < 0 {
            self.lock().streams[index].markers.remove(&id);
            return Err(hr);
        }
        Ok(())
    }

    pub(super) unsafe fn pump(self: &Arc<Self>, index: usize) -> Hr<()> {
        let sink = {
            let mut st = self.lock();
            check_hr(st.status)?;
            let s = &mut st.streams[index];
            if s.pumping {
                return Ok(());
            }
            s.pumping = true;
            s.sink.clone()
        };
        loop {
            let item = {
                let mut st = self.lock();
                let status = st.status;
                let stream = &mut st.streams[index];
                if status < 0
                    || (!self.rateless
                        && stream.stats.dw_num_outstanding_sink_sample_requests == 0
                        && matches!(stream.queue.front(), Some(Item::Data(_))))
                {
                    stream.pumping = false;
                    return check_hr(status);
                }
                let Some(item) = stream.queue.pop_front() else {
                    stream.pumping = false;
                    return Ok(());
                };
                item
            };
            let outcome = match &item {
                Item::Data(packet) => check_hr(com_call_slot(
                    sink.as_ptr(),
                    10,
                    packet.sample.as_ptr() as u64,
                    0,
                    0,
                )),
                Item::Marker {
                    kind,
                    timestamp,
                    action,
                } => self.deliver_marker(index, &sink, *kind, *timestamp, *action),
            };
            if let Err(hr) = outcome {
                let mut st = self.lock();
                st.streams[index].pumping = false;
                if hr == MF_E_NOTACCEPTING && !self.rateless && matches!(item, Item::Data(_)) {
                    st.streams[index].queue.push_front(item);
                    let requests = st.streams[index]
                        .stats
                        .dw_num_outstanding_sink_sample_requests;
                    st.record(index, |stats| {
                        stats.dw_num_outstanding_sink_sample_requests = stats
                            .dw_num_outstanding_sink_sample_requests
                            .saturating_sub(requests)
                    });
                    return Ok(());
                }
                drop(st);
                self.fail(hr);
                return Err(hr);
            }
            if let Item::Data(packet) = item {
                let mut st = self.lock();
                let requested = st.streams[index]
                    .stats
                    .dw_num_outstanding_sink_sample_requests
                    != 0;
                st.record(index, |stats| {
                    stats.dw_byte_count_queued =
                        stats.dw_byte_count_queued.saturating_sub(packet.bytes);
                    stats.qw_byte_count_processed = stats
                        .qw_byte_count_processed
                        .saturating_add(packet.bytes as u64);
                    stats.qw_num_samples_processed =
                        stats.qw_num_samples_processed.saturating_add(1);
                    stats.ll_last_timestamp_processed = packet.timestamp;
                    if requested {
                        stats.dw_num_outstanding_sink_sample_requests = stats
                            .dw_num_outstanding_sink_sample_requests
                            .saturating_sub(1);
                    }
                });
            }
        }
    }

    pub(super) unsafe fn finalize(self: &Arc<Self>) -> Hr<()> {
        let guard = self.mutation()?;
        let count = {
            let mut st = self.lock();
            st.require(Phase::Writing)?;
            st.phase = Phase::Finishing;
            st.remaining = st.streams.len();
            if self.callback.is_some() {
                st.final_reference = Some(self.clone());
            }
            st.remaining
        };
        drop(guard);
        for index in 0..count {
            let converter = self.lock().streams[index].converter.clone();
            let result = (|| {
                if let Some(converter) = converter {
                    self.enqueue(index, converter.drain()?)?;
                }
                self.marker(index, END_SEGMENT, 0, Some(Action::Final))
            })();
            if let Err(hr) = result {
                self.complete(hr);
                break;
            }
        }
        if self.callback.is_some() {
            return Ok(());
        }
        let st = self
            .done
            .wait_while(self.lock(), |st| st.phase != Phase::Finished)
            .unwrap_or_else(|e| e.into_inner());
        check_hr(st.status)
    }

    unsafe fn begin_finalize(self: &Arc<Self>) -> Hr<()> {
        match self.sink.query_interface(&IID_IMFFinalizableMediaSink) {
            Ok(sink) => {
                let callback = listener(self, Notification::Finalize(sink.clone()));
                check_hr(com_call_slot(
                    sink.as_ptr(),
                    12,
                    callback.as_ptr() as u64,
                    0,
                    0,
                ))
            }
            Err(E_NOINTERFACE) => {
                self.complete(S_OK);
                Ok(())
            }
            Err(hr) => Err(hr),
        }
    }

    unsafe fn fail(self: &Arc<Self>, hr: HRESULT) {
        let finalizing = {
            let mut st = self.lock();
            if matches!(st.phase, Phase::Completing | Phase::Finished) {
                return;
            }
            if st.status >= 0 {
                st.status = hr;
            }
            st.phase == Phase::Finishing
        };
        if finalizing {
            self.complete(hr);
        }
    }

    unsafe fn complete(self: &Arc<Self>, hr: HRESULT) {
        let (clock, status) = {
            let mut st = self.lock();
            if st.phase != Phase::Finishing {
                return;
            }
            st.phase = Phase::Completing;
            (st.clock.take(), if st.status < 0 { st.status } else { hr })
        };
        let detached = clock.map_or(Ok(()), |clock| detach_clock(&self.sink, clock));
        let status = if status < 0 {
            status
        } else {
            detached.err().unwrap_or(status)
        };
        let hold = {
            let mut st = self.lock();
            st.status = status;
            st.phase = Phase::Finished;
            st.final_reference.take()
        };
        self.done.notify_all();
        if let Some(cb) = &self.callback {
            let _ = com_call_slot(cb.as_ptr(), 3, status as u32 as u64, 0, 0);
        }
        drop(hold);
    }
}
