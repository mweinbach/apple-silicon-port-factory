//! Asynchronous capture. One Media Foundation timer services a FIFO of
//! requests. The timer owns a source reference and an epoch, so a callback
//! racing Stop cannot read packets from a subsequent Start.
use super::*;
use crate::audio::{
    audioclient::{new_client, AUDCLNT_BUFFERFLAGS_SILENT},
    com::{IID_IAudioCaptureClient, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_S_BUFFER_EMPTY},
};
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
use crate::misc::colorcnv::write_mf_sample;
use crate::misc::mfplat::{IID_IMFAsyncCallback, MFScheduleWorkItem};
use crate::types::E_NOTIMPL;

const MF_E_AUDIO_RECORDING_DEVICE_INVALIDATED: HRESULT = 0xc00d_3ea1u32 as HRESULT;
pub(in crate::misc::mf::device_source) const TOKEN: Guid =
    guid("8294da66-f328-4805-b551-00deb4c57a61");
const DISCONTINUITY: Guid = guid("9cdf01d9-a0f0-43ba-b077-eaa06cbd728a");

pub(super) struct Capture {
    client: ComPtr,
    service: ComPtr,
    rate: u32,
    align: u16,
}
struct Packet {
    data: Vec<u8>,
    time: i64,
    duration: i64,
    discontinuity: bool,
}

fn audio_result(hr: HRESULT) -> Result<(), HRESULT> {
    if hr == AUDCLNT_E_DEVICE_INVALIDATED {
        Err(MF_E_AUDIO_RECORDING_DEVICE_INVALIDATED)
    } else {
        check_hr(hr)
    }
}

impl Capture {
    pub(super) unsafe fn open(endpoint: Arc<AudioEndpoint>) -> Result<Self, HRESULT> {
        let format = endpoint.mix_format();
        let bytes = format.extensible_bytes();
        let client = ComPtr::from_raw(new_client(endpoint).cast()).ok_or(E_OUTOFMEMORY)?;
        // Shared-mode capture only. No loopback, event callback or host
        // recording flags. WASAPI owns packet pacing and invalidation.
        let args = [0, 0, 0, 0, bytes.as_ptr() as u64, 0];
        audio_result(com_call_slot_raw(client.as_ptr(), 3, &args).ok_or(E_UNEXPECTED)? as HRESULT)?;
        let service = receive_com(|out| {
            com_call_slot(
                client.as_ptr(),
                14,
                &IID_IAudioCaptureClient as *const _ as u64,
                out as u64,
                0,
            )
        })?;
        audio_result(com_call_slot(client.as_ptr(), 10, 0, 0, 0))?;
        Ok(Self {
            client,
            service,
            rate: format.rate,
            align: format.block_align,
        })
    }

    fn timestamp(&self, pos: u64) -> i64 {
        ((pos as u128 * 10_000_000) / u128::from(self.rate)).min(i64::MAX as u128) as i64
    }

    unsafe fn read(&self) -> Result<Option<Packet>, HRESULT> {
        let mut bytes = null_mut::<u8>();
        let mut frames = 0u32;
        let mut flags = 0u32;
        let mut position = 0u64;
        let args = [
            &mut bytes as *mut _ as u64,
            &mut frames as *mut _ as u64,
            &mut flags as *mut _ as u64,
            &mut position as *mut _ as u64,
            0,
        ];
        let hr = com_call_slot_raw(self.service.as_ptr(), 3, &args).ok_or(E_UNEXPECTED)? as HRESULT;
        if hr == AUDCLNT_S_BUFFER_EMPTY {
            return Ok(None);
        }
        audio_result(hr)?;
        let len = frames as usize * self.align as usize;
        let mut data = Vec::new();
        let copy = if len == 0 || (bytes.is_null() && flags & AUDCLNT_BUFFERFLAGS_SILENT == 0) {
            Err(E_UNEXPECTED)
        } else if data.try_reserve_exact(len).is_err() {
            Err(E_OUTOFMEMORY)
        } else {
            if flags & AUDCLNT_BUFFERFLAGS_SILENT != 0 {
                // WASAPI explicitly says ppData may be undefined for a
                // silent packet. The endpoint's negotiated mix is float32.
                data.resize(len, 0u8);
            } else {
                data.extend_from_slice(std::slice::from_raw_parts(bytes, len));
            }
            Ok(())
        };
        let consumed = if copy.is_ok() { frames } else { 0 };
        audio_result(com_call_slot(
            self.service.as_ptr(),
            4,
            consumed as u64,
            0,
            0,
        ))?;
        copy?;
        let time = self.timestamp(position);
        let duration = self.timestamp(position.saturating_add(u64::from(frames))) - time;
        Ok(Some(Packet {
            data,
            time,
            duration,
            discontinuity: position == 0 || flags & 1 != 0,
        }))
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = com_call_slot(self.client.as_ptr(), 11, 0, 0, 0);
        }
    }
}

impl Packet {
    unsafe fn sample(&self, token: Option<ComPtr>) -> Result<ComPtr, HRESULT> {
        let sample = receive_com(|out| {
            write_mf_sample(&mut *out, &self.data, Some(self.time), Some(self.duration))
        })?;
        if let Some(token) = token {
            check_hr(com_call_slot(
                sample.as_ptr(),
                27,
                &TOKEN as *const _ as u64,
                token.as_usize() as u64,
                0,
            ))?;
        }
        if self.discontinuity {
            check_hr(com_call_slot(
                sample.as_ptr(),
                21,
                &DISCONTINUITY as *const _ as u64,
                1,
                0,
            ))?;
        }
        Ok(sample)
    }
}

struct Work {
    source: ComPtr,
    epoch: u64,
}
type Callback = *mut ComObj<Work>;

unsafe extern "win64" fn query_work(this: Callback, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}
unsafe extern "win64" fn parameters(_: Callback, _: *mut u32, _: *mut u32) -> HRESULT {
    E_NOTIMPL
}

unsafe fn schedule(source: &Source, state: &mut State, delay_ms: i64) -> Result<(), HRESULT> {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            query_work as *const () as usize,
            com_add_ref::<Work> as *const () as usize,
            com_release::<Work> as *const () as usize,
            parameters as *const () as usize,
            invoke as *const () as usize,
        ]
    });
    let work = Work {
        source: ComPtr::retain(source.view(View::Source).cast()).unwrap(),
        epoch: state.epoch,
    };
    let callback = ComObj::new(table, work);
    let mut key = 0;
    let hr = MFScheduleWorkItem(callback.cast(), null_mut(), -delay_ms, &mut key);
    ComObj::release(callback);
    check_hr(hr)?;
    state.work_key = Some(key);
    Ok(())
}

unsafe fn pump(source: &Source, epoch: u64) -> Result<(), HRESULT> {
    let (packet, token) = {
        let mut state = source.state.lock().unwrap();
        if state.closed || state.epoch != epoch {
            return Ok(());
        }
        state.work_key = None;
        if state.requests.is_empty() {
            return Ok(());
        }
        let Some(capture) = &state.capture else {
            return Ok(());
        };
        let Some(packet) = capture.read()? else {
            return schedule(source, &mut state, 2);
        };
        state.processing = true;
        (packet, state.requests.pop_front().unwrap())
    };
    // Token AddRef, event notifications and sample Release may reenter
    // arbitrary guest code. Deliver outside the state lock.
    let sample = packet.sample(token)?;
    if source.state.lock().unwrap().epoch == epoch {
        check_hr(source.queue(View::Stream, ME_MEDIA_SAMPLE, S_OK, sample.as_ptr()))?;
    }
    let mut state = source.state.lock().unwrap();
    if state.epoch == epoch {
        state.processing = false;
        if !state.requests.is_empty() {
            schedule(source, &mut state, 0)?;
        }
    }
    Ok(())
}

unsafe extern "win64" fn invoke(this: Callback, _: Object) -> HRESULT {
    let work = ComObj::inner(this);
    let source = owner(work.source.as_ptr().cast());
    if let Err(hr) = pump(source, work.epoch) {
        let old = {
            let mut state = source.state.lock().unwrap();
            if state.epoch != work.epoch {
                return S_OK;
            }
            let next = State {
                epoch: state.epoch.wrapping_add(1),
                announced: state.announced,
                ..Default::default()
            };
            std::mem::replace(&mut *state, next)
        };
        drop(old);
        let _ = source.queue(View::Source, ME_ERROR, hr, null_mut());
    }
    S_OK
}

pub(super) unsafe extern "win64" fn request(this: This, token: Object) -> HRESULT {
    let source = owner(this);
    let token = ComPtr::retain(token);
    let mut state = source.state.lock().unwrap();
    if state.closed {
        return MF_E_SHUTDOWN;
    }
    if state.capture.is_none() {
        return MF_E_MEDIA_SOURCE_WRONGSTATE;
    }
    if state.requests.len() >= 256 {
        return MF_E_NOTACCEPTING;
    }
    if state.requests.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    if state.work_key.is_none() && !state.processing {
        if let Err(hr) = schedule(source, &mut state, 0) {
            return hr;
        }
    }
    state.requests.push_back(token);
    S_OK
}
