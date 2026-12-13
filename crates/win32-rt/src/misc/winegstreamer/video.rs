//! Synchronous IV50 IMFTransform for the private Wine factory.
//! Type order, stream attributes and negotiation follow Wine 12.0-rc2
//! dlls/winegstreamer/video_decoder.c, Copyright 2022 Rémi Bernon and
//! 2023 Shaun Ren for CodeWeavers, LGPL-2.1-or-later. Packet decoding and
//! CPU memory output use the runtime's version-checked FFmpeg codec API.
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_slot, com_release, guid, qi_helper,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
};
use crate::misc::colorcnv::{
    mf_attr_get_guid, mf_attr_get_u32, mf_attr_get_u64, mf_attr_set_u32, mf_attr_set_u64,
    read_mf_sample, write_mf_sample, MftInputStreamInfo, MFT_INPUT_STATUS_ACCEPT_DATA,
    MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER, MFT_INPUT_STREAM_WHOLE_SAMPLES,
    MFT_OUTPUT_STATUS_SAMPLE_READY, MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER, MFT_OUTPUT_STREAM_WHOLE_SAMPLES,
    MFT_SET_TYPE_TEST_ONLY,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_E_TRANSFORM_TYPE_NOT_SET,
};
use crate::misc::mfplat::{
    format_helpers::*, MFCreateAttributes, MFCreateVideoMediaTypeFromSubtype,
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::{
    ffi::c_void,
    ptr::null_mut,
    sync::{Arc, Mutex, OnceLock},
};

mod decoder;
mod layout;
mod negotiation;
use decoder::Decoder;
use layout::{Dimensions, Layout};

type Object = *mut c_void;
type This = *mut ComObj<Transform>;
const IV50: Guid = mediatype_guid(u32::from_le_bytes(*b"IV50"));
const OUTPUTS: [Guid; 9] = [
    MF_VIDEO_FORMAT_YV12,
    MF_VIDEO_FORMAT_YUY2,
    MF_VIDEO_FORMAT_NV11,
    MF_VIDEO_FORMAT_NV12,
    MF_VIDEO_FORMAT_RGB32,
    MF_VIDEO_FORMAT_RGB24,
    MF_VIDEO_FORMAT_RGB565,
    MF_VIDEO_FORMAT_RGB555,
    MF_VIDEO_FORMAT_RGB8,
];
const DEFAULT_RATE: u64 = (30000u64 << 32) | 1001;
const SQUARE: u64 = (1u64 << 32) | 1;

struct Transform {
    attributes: ComPtr,
    output_attributes: ComPtr,
    state: Mutex<State>,
}

struct Input {
    media: ComPtr,
    rate: u64,
    aspect: u64,
}
struct Output {
    media: ComPtr,
    layout: Layout,
}
struct Pending {
    time: Option<i64>,
    duration: Option<i64>,
}
#[derive(Default)]
struct State {
    input: Option<Arc<Input>>,
    output: Option<Arc<Output>>,
    dimensions: Option<Dimensions>,
    decoder: Option<Decoder>,
    pending: Option<Arc<Pending>>,
    draining: bool,
    delivering: bool,
}
impl State {
    fn accepts(&self) -> bool {
        !self.draining && !self.delivering && self.pending.is_none()
    }
    fn flush(&mut self) {
        self.decoder = None;
        self.pending = None;
        self.draining = false;
        self.delivering = false;
    }
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFTransform])
}
unsafe extern "win64" fn limits(
    _: This,
    imin: *mut u32,
    imax: *mut u32,
    omin: *mut u32,
    omax: *mut u32,
) -> HRESULT {
    let outputs = [imin, imax, omin, omax];
    if outputs.iter().any(|p| p.is_null()) {
        return E_POINTER;
    }
    for p in outputs {
        p.write_unaligned(1);
    }
    S_OK
}
unsafe extern "win64" fn counts(_: This, inputs: *mut u32, outputs: *mut u32) -> HRESULT {
    if inputs.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    inputs.write_unaligned(1);
    outputs.write_unaligned(1);
    S_OK
}
unsafe extern "win64" fn ids(_: This, _: u32, _: *mut u32, _: u32, _: *mut u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn input_info(_: This, id: u32, info: *mut MftInputStreamInfo) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    info.write_unaligned(MftInputStreamInfo {
        dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES | MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER,
        ..Default::default()
    });
    S_OK
}
unsafe extern "win64" fn output_info(
    this: This,
    id: u32,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let state = ComObj::inner(this).state.lock().unwrap();
    let bytes = state
        .output
        .as_ref()
        .map(|o| o.layout.bytes)
        .or_else(|| state.dimensions.map(|s| s.width * s.height * 4))
        .unwrap_or(0);
    info.write_unaligned(MftOutputStreamInfo {
        dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES
            | MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
            | MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE,
        cb_size: bytes,
        cb_alignment: 0,
    });
    S_OK
}
unsafe fn return_object(source: &ComPtr, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ptr = source.as_ptr();
    com_call_add_ref(ptr);
    out.write_unaligned(ptr);
    S_OK
}
unsafe extern "win64" fn attrs(this: This, out: *mut Object) -> HRESULT {
    return_object(&ComObj::inner(this).attributes, out)
}
unsafe extern "win64" fn input_attrs(_: This, _: u32, _: *mut Object) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn output_attrs(this: This, id: u32, out: *mut Object) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    return_object(&ComObj::inner(this).output_attributes, out)
}
unsafe extern "win64" fn delete(_: This, _: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn add(_: This, _: u32, _: *const u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn input_status(this: This, id: u32, status: *mut u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if status.is_null() {
        return E_POINTER;
    }
    let state = ComObj::inner(this).state.lock().unwrap();
    if state.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    status.write_unaligned(if state.accepts() {
        MFT_INPUT_STATUS_ACCEPT_DATA
    } else {
        0
    });
    S_OK
}
unsafe extern "win64" fn output_status(this: This, status: *mut u32) -> HRESULT {
    if status.is_null() {
        return E_POINTER;
    }
    let state = ComObj::inner(this).state.lock().unwrap();
    status.write_unaligned(if state.pending.is_some() {
        MFT_OUTPUT_STATUS_SAMPLE_READY
    } else {
        0
    });
    S_OK
}
unsafe extern "win64" fn bounds(_: This, _: i64, _: i64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn event(_: This, _: u32, _: Object) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn message(this: This, msg: u32, param: usize) -> HRESULT {
    let mut state = ComObj::inner(this).state.lock().unwrap();
    match msg {
        MFT_MESSAGE_COMMAND_FLUSH => state.flush(),
        MFT_MESSAGE_COMMAND_DRAIN => state.draining = true,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM => state.draining = false,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM | 0x1000_0000 | 0x1000_0001 => {}
        MFT_MESSAGE_SET_D3D_MANAGER if param == 0 => {}
        _ => return E_NOTIMPL,
    }
    S_OK
}

unsafe extern "win64" fn input(this: This, id: u32, sample: Object, flags: u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }
    if flags != 0 {
        return E_INVALIDARG;
    }
    let transform = ComObj::inner(this);
    let expected = {
        let state = transform.state.lock().unwrap();
        let Some(output) = state.output.clone() else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if !state.accepts() {
            return MF_E_NOTACCEPTING;
        }
        output
    };
    // ConvertToContiguousBuffer and timestamps may invoke the guest.
    let Some((bytes, time, duration)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let mut state = transform.state.lock().unwrap();
    if !state
        .output
        .as_ref()
        .is_some_and(|v| Arc::ptr_eq(v, &expected))
    {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if !state.accepts() {
        return MF_E_NOTACCEPTING;
    }
    if state.decoder.is_none() {
        state.decoder = match Decoder::new(expected.layout.size) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        };
    }
    match state.decoder.as_mut().unwrap().submit(&bytes, time) {
        Ok(Some(size)) => {
            state.dimensions = Some(size);
            let rate = state.input.as_ref().unwrap().rate;
            let period = (10_000_000i64 * (rate as u32 as i64)) / (rate >> 32) as i64;
            state.pending = Some(Arc::new(Pending {
                time,
                duration: duration.or(Some(period)),
            }));
        }
        Ok(None) => {}
        Err(hr) => return hr,
    }
    S_OK
}

unsafe extern "win64" fn output(
    this: This,
    flags: u32,
    count: u32,
    buffers: *mut MftOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    if count != 1 || flags != 0 {
        return E_INVALIDARG;
    }
    if buffers.is_null() || status.is_null() {
        return E_POINTER;
    }
    let mut out = buffers.read_unaligned();
    if out.dw_stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let transform = ComObj::inner(this);
    let (pending, bytes) = {
        let mut state = transform.state.lock().unwrap();
        let Some(layout) = state.output.as_ref().map(|o| o.layout) else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        status.write_unaligned(0);
        out.dw_status = 0;
        out.p_events = null_mut();
        buffers.write_unaligned(out);
        if out.p_sample.is_null() {
            return E_INVALIDARG;
        }
        let Some(frame) = state.pending.clone() else {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        };
        if state.delivering {
            return MF_E_NOTACCEPTING;
        }
        if Some(layout.size) != state.dimensions {
            out.dw_status = 0x100; // MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE
            buffers.write_unaligned(out);
            return MF_E_TRANSFORM_STREAM_CHANGE;
        }
        let decoded = match state.decoder.as_ref().unwrap().render(layout) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        state.delivering = true;
        (frame, decoded)
    };
    let hr = write_mf_sample(&mut out.p_sample, &bytes, pending.time, pending.duration);
    let mut state = transform.state.lock().unwrap();
    if state
        .pending
        .as_ref()
        .is_some_and(|v| Arc::ptr_eq(v, &pending))
    {
        state.delivering = false;
        if hr >= 0 {
            state.decoder.as_mut().unwrap().consume();
            state.pending = None;
        }
    }
    hr
}

fn table() -> *const usize {
    static TABLE: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Transform> as *const () as usize,
            com_release::<Transform> as *const () as usize,
            limits as *const () as usize,
            counts as *const () as usize,
            ids as *const () as usize,
            input_info as *const () as usize,
            output_info as *const () as usize,
            attrs as *const () as usize,
            input_attrs as *const () as usize,
            output_attrs as *const () as usize,
            delete as *const () as usize,
            add as *const () as usize,
            negotiation::available_input as *const () as usize,
            negotiation::available_output as *const () as usize,
            negotiation::set_input as *const () as usize,
            negotiation::set_output as *const () as usize,
            negotiation::current_input as *const () as usize,
            negotiation::current_output as *const () as usize,
            input_status as *const () as usize,
            output_status as *const () as usize,
            bounds as *const () as usize,
            event as *const () as usize,
            message as *const () as usize,
            input as *const () as usize,
            output as *const () as usize,
        ]
    })
}

unsafe fn attributes() -> Result<ComPtr, HRESULT> {
    let mut attrs = null_mut();
    let hr = MFCreateAttributes(&mut attrs, 0);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(attrs).ok_or(E_OUTOFMEMORY)
}

pub(super) unsafe fn create(out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let attrs = match attributes() {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let output_attributes = match attributes() {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let inner = Transform {
        attributes: attrs,
        output_attributes,
        state: Mutex::default(),
    };
    out.write_unaligned(ComObj::new(table(), inner).cast());
    S_OK
}

#[cfg(test)]
mod tests;
