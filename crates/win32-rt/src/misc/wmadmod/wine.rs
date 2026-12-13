//! Private factory used only by winegstreamer_create_wma_decoder. Retain
//! wmadmod's format negotiation and property stores, with per-instance
//! packet decoding and optional COM aggregation. ABI and aggregation follow
//! Wine 12.0-rc2 dlls/winegstreamer/wma_decoder.c (Copyright 2022 Rémi Bernon
//! for CodeWeavers, LGPL-2.1-or-later).
use super::*;
use crate::com::{com_call_add_ref, com_call_slot};
use crate::misc::colorcnv::{mf_attr_get_u32, write_dmo_buffer, write_mf_sample};
use crate::misc::mfplat::format_helpers::{
    MF_MEDIA_TYPE_AUDIO, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT,
};
use crate::misc::mfplat::{MF_E_ATTRIBUTENOTFOUND, MF_MT_USER_DATA};
use crate::types::E_FAIL;
use std::collections::VecDeque;
use std::ptr::null_mut;
use std::sync::Arc;
mod decoder;
use decoder::Decoder;

type Object = *mut c_void;
type Owner = *mut WmaDecObj;
struct Block {
    bytes: Vec<u8>,
    time: Option<i64>,
    duration: i64,
}
#[derive(Default)]
struct State {
    decoder: Option<Decoder>,
    blocks: VecDeque<Arc<Block>>,
    delivering: bool,
    drained: bool,
}
#[repr(C)]
pub(super) struct Extension {
    vtbl: *const usize,
    owner: Owner,
    outer: Object,
    state: Mutex<State>,
}

unsafe fn ext<'a>(obj: Owner) -> &'a Extension {
    (*obj).wine.as_deref().unwrap()
}
unsafe extern "win64" fn inner_qi(
    this: *mut Extension,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(kind) = read_guid(iid) else {
        return E_POINTER;
    };
    if kind == IID_IUnknown {
        wma_add_ref((*this).owner);
        out.write_unaligned(this.cast());
        return S_OK;
    }
    let hr = wma_qi_inner((*this).owner, iid, out);
    if hr >= 0 {
        // The returned public view is controlled by the outer IUnknown.
        com_call_add_ref((*this).outer);
        wma_release((*this).owner);
    }
    hr
}
unsafe extern "win64" fn inner_add(this: *mut Extension) -> u32 {
    wma_add_ref((*this).owner)
}
unsafe extern "win64" fn inner_release(this: *mut Extension) -> u32 {
    wma_release((*this).owner)
}

macro_rules! delegation {
    ($qi:ident,$add:ident,$release:ident,$owner:ident) => {
        unsafe extern "win64" fn $qi(this: usize, iid: *const Guid, out: *mut Object) -> HRESULT {
            let owner = $owner(this);
            let outer = ext(owner).outer;
            if outer.is_null() {
                wma_qi_inner(owner, iid, out)
            } else {
                com_call_qi(outer, iid, out)
            }
        }
        unsafe extern "win64" fn $add(this: usize) -> u32 {
            let owner = $owner(this);
            let outer = ext(owner).outer;
            if outer.is_null() {
                wma_add_ref(owner)
            } else {
                com_call_add_ref(outer)
            }
        }
        unsafe extern "win64" fn $release(this: usize) -> u32 {
            let owner = $owner(this);
            let outer = ext(owner).outer;
            if outer.is_null() {
                wma_release(owner)
            } else {
                com_call_release(outer)
            }
        }
    };
}
delegation!(dmo_query, dmo_add, dmo_drop, obj_from_dmo);
delegation!(mft_query, mft_add, mft_drop, obj_from_mft);
delegation!(bag_query, bag_add, bag_drop, obj_from_bag);
delegation!(store_query, store_add, store_drop, obj_from_props);

unsafe fn reset(owner: Owner) {
    *ext(owner).state.lock().unwrap() = State::default();
}

unsafe fn read_private_data(mt: Object) -> Result<Vec<u8>, HRESULT> {
    let key = (&MF_MT_USER_DATA as *const Guid) as u64;
    let mut len = 0u32;
    let hr = com_call_slot(mt, 14, key, (&mut len as *mut u32) as u64, 0);
    if hr == MF_E_ATTRIBUTENOTFOUND {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    if hr < 0 {
        return Err(hr);
    }
    if len > 65535 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let mut data = vec![0u8; len as usize];
    if len != 0 {
        let args = [
            key,
            data.as_mut_ptr() as u64,
            len as u64,
            (&mut len as *mut u32) as u64,
        ];
        let hr = crate::com::com_call_slot_raw(mt, 15, &args).ok_or(E_POINTER)? as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if len as usize > data.len() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        data.truncate(len as usize);
    }
    Ok(data)
}

unsafe extern "win64" fn mf_set_input(this: usize, id: u32, mt: Object, flags: u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags & !MFT_SET_TYPE_TEST_ONLY != 0 {
        return E_INVALIDARG;
    }
    let owner = obj_from_mft(this);
    if mt.is_null() {
        if flags & MFT_SET_TYPE_TEST_ONLY == 0 {
            let mut types = (*owner).state.lock().unwrap();
            types.input = None;
            types.output = None;
            drop(types);
            reset(owner);
        }
        return S_OK;
    }
    let mut spec = match parse_audio_mf_media_type(mt, WMA_INPUT_SUBTYPES) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if !valid_format(&spec, true)
        || !matches!(
            mf_attr_get_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT),
            Some(1..=65535)
        )
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    spec.extra_data = match read_private_data(mt) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if flags & MFT_SET_TYPE_TEST_ONLY == 0 {
        let mut types = (*owner).state.lock().unwrap();
        types.input = Some(spec);
        types.output = None;
        drop(types);
        reset(owner);
    }
    S_OK
}

unsafe extern "win64" fn mf_current_input(this: usize, id: u32, out: *mut Object) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(spec) = (*obj_from_mft(this)).state.lock().unwrap().input.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    let mt = match create_audio_mf_media_type(&spec) {
        Ok(mt) => mt,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(
        mt,
        26,
        &MF_MT_USER_DATA as *const Guid as u64,
        spec.extra_data.as_ptr() as u64,
        spec.extra_data.len() as u64,
    );
    if hr < 0 {
        com_call_release(mt);
        return hr;
    }
    out.write_unaligned(mt);
    S_OK
}

unsafe extern "win64" fn mf_in_info(
    this: usize,
    id: u32,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let types = (*obj_from_mft(this)).state.lock().unwrap();
    let (Some(input), Some(_)) = (&types.input, &types.output) else {
        info.write_unaligned(MftInputStreamInfo::default());
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    info.write_unaligned(MftInputStreamInfo {
        cb_size: u32::from(input.block_align),
        cb_alignment: 1,
        ..Default::default()
    });
    S_OK
}

unsafe extern "win64" fn mf_out_info(
    this: usize,
    id: u32,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let types = (*obj_from_mft(this)).state.lock().unwrap();
    let (Some(_), Some(output)) = (&types.input, &types.output) else {
        info.write_unaligned(MftOutputStreamInfo::default());
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    // libavcodec emits variable-length blocks. Permit callers to ask us
    // to allocate a sample if there is no fixed output buffer.
    info.write_unaligned(MftOutputStreamInfo {
        cb_size: output.avg_bytes_per_sec.max(8192),
        cb_alignment: 1,
        dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    });
    S_OK
}
fn valid_format(spec: &AudioStreamSpec, input: bool) -> bool {
    if spec.format_tag as u32 != spec.subtype.d1
        || spec.block_align == 0
        || spec.channels > 8
        || spec.sample_rate > i32::MAX as u32
    {
        return false;
    }
    if input {
        return true;
    }
    let Some(align) = spec.channels.checked_mul(spec.bits_per_sample / 8) else {
        return false;
    };
    align == spec.block_align
        && spec.sample_rate.checked_mul(align as u32) == Some(spec.avg_bytes_per_sec)
}

unsafe extern "win64" fn mf_set_output(this: usize, id: u32, mt: Object, flags: u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags & !MFT_SET_TYPE_TEST_ONLY != 0 {
        return E_INVALIDARG;
    }
    let owner = obj_from_mft(this);
    let spec = if mt.is_null() {
        None
    } else {
        if (*owner).state.lock().unwrap().input.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        let spec = match parse_audio_mf_media_type(mt, WMA_OUTPUT_SUBTYPES) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        if !valid_format(&spec, false)
            || mf_attr_get_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT)
                != Some(u32::from(spec.block_align))
            || mf_attr_get_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE)
                != Some(u32::from(spec.bits_per_sample))
            || mf_attr_get_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND)
                != Some(spec.avg_bytes_per_sec)
        {
            return MF_E_INVALIDMEDIATYPE;
        }
        Some(spec)
    };
    let mut types = (*owner).state.lock().unwrap();
    if let Some(spec) = spec.as_ref() {
        if !types.validate_output(spec) {
            return MF_E_INVALIDMEDIATYPE;
        }
    }
    if flags & MFT_SET_TYPE_TEST_ONLY == 0 {
        types.output = spec;
        reset(owner);
    }
    S_OK
}

unsafe fn dmo_type(
    this: usize,
    id: u32,
    mt: *const DmoMediaType,
    flags: u32,
    input: bool,
) -> HRESULT {
    if id != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags != 0 && flags != DMO_SET_TYPEF_TEST_ONLY && flags != DMO_SET_TYPEF_CLEAR {
        return E_INVALIDARG;
    }
    let spec = if flags == DMO_SET_TYPEF_CLEAR {
        None
    } else {
        if mt.is_null() {
            return E_POINTER;
        }
        let media = mt.read_unaligned();
        if input && flags == DMO_SET_TYPEF_TEST_ONLY {
            return if media.majortype == MF_MEDIA_TYPE_AUDIO
                && WMA_INPUT_SUBTYPES.contains(&media.subtype)
            {
                S_OK
            } else {
                DMO_E_TYPE_NOT_ACCEPTED
            };
        }
        if !media.pb_format.is_null()
            && crate::kernel32::memory::inaccessible(
                media.pb_format as usize,
                media.cb_format as usize,
                false,
            )
            .is_some()
        {
            return DMO_E_TYPE_NOT_ACCEPTED;
        }
        let kinds = if input {
            WMA_INPUT_SUBTYPES
        } else {
            WMA_OUTPUT_SUBTYPES
        };
        let spec = match parse_audio_dmo_media_type(&media, kinds) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        if !valid_format(&spec, input) {
            return DMO_E_TYPE_NOT_ACCEPTED;
        }
        Some(spec)
    };
    let owner = obj_from_dmo(this);
    let mut types = (*owner).state.lock().unwrap();
    if !input {
        if let Some(spec) = spec.as_ref() {
            if types.input.is_none() {
                return DMO_E_TYPE_NOT_SET;
            }
            if !types.validate_output(spec) {
                return DMO_E_TYPE_NOT_ACCEPTED;
            }
        }
    }
    if flags != DMO_SET_TYPEF_TEST_ONLY {
        if input {
            types.input = spec;
            types.output = None;
        } else {
            types.output = spec;
        }
        reset(owner);
    }
    S_OK
}
unsafe extern "win64" fn dmo_input_type(
    this: usize,
    id: u32,
    mt: *const DmoMediaType,
    flags: u32,
) -> HRESULT {
    dmo_type(this, id, mt, flags, true)
}

unsafe extern "win64" fn dmo_output_type(
    this: usize,
    id: u32,
    mt: *const DmoMediaType,
    flags: u32,
) -> HRESULT {
    dmo_type(this, id, mt, flags, false)
}

unsafe fn ready(owner: Owner) -> bool {
    let types = (*owner).state.lock().unwrap();
    types.input.is_some() && types.output.is_some()
}
unsafe fn accepts(owner: Owner) -> bool {
    let state = ext(owner).state.lock().unwrap();
    state.blocks.is_empty() && !state.drained && !state.delivering
}

unsafe fn submit(owner: Owner, bytes: Option<&[u8]>, time: Option<i64>, dmo: bool) -> HRESULT {
    let types = (*owner).state.lock().unwrap();
    let (Some(input), Some(output)) = (&types.input, &types.output) else {
        return if dmo {
            DMO_E_TYPE_NOT_SET
        } else {
            MF_E_TRANSFORM_TYPE_NOT_SET
        };
    };
    let mut state = ext(owner).state.lock().unwrap();
    if bytes.is_some() && (!state.blocks.is_empty() || state.delivering || state.drained) {
        return if dmo {
            DMO_E_NOTACCEPTING
        } else {
            MF_E_NOTACCEPTING
        };
    }
    if state.decoder.is_none() {
        if bytes.is_none() {
            state.drained = !dmo;
            return S_OK;
        }
        if !decoder::available() {
            log::warn!("winegstreamer: WMA decode requires libavcodec and libswresample");
            return E_FAIL;
        }
        state.decoder = match Decoder::new(input, output) {
            Ok(d) => Some(d),
            Err(hr) => return hr,
        };
    }
    drop(types);
    let decoder = state.decoder.as_mut().unwrap();
    match decoder.decode(bytes, time) {
        Err(hr) => return hr,
        Ok(Some(block)) => state.blocks.push_back(Arc::new(block)),
        Ok(None) => {}
    }
    if bytes.is_none() {
        // A DMO discontinuity ends the current sequence. Permit the next
        // sequence after the final buffered samples have been collected.
        if dmo {
            state.decoder = None;
        } else {
            state.drained = true;
        }
    }
    S_OK
}

unsafe fn deliver(owner: Owner, dmo: bool, write: impl FnOnce(&Block) -> HRESULT) -> HRESULT {
    if !ready(owner) {
        return if dmo {
            DMO_E_TYPE_NOT_SET
        } else {
            MF_E_TRANSFORM_TYPE_NOT_SET
        };
    }
    let extension = ext(owner);
    let block = {
        let mut state = extension.state.lock().unwrap();
        if state.delivering {
            return if dmo {
                DMO_E_NOTACCEPTING
            } else {
                MF_E_NOTACCEPTING
            };
        }
        let Some(block) = state.blocks.front().cloned() else {
            return if dmo {
                S_FALSE
            } else {
                MF_E_TRANSFORM_NEED_MORE_INPUT
            };
        };
        state.delivering = true;
        block
    };
    // Neither guest sample writes nor reentrant allocator calls run under
    // a codec lock. A short output buffer leaves the block available.
    let hr = write(&block);
    let mut state = extension.state.lock().unwrap();
    if state
        .blocks
        .front()
        .is_some_and(|front| Arc::ptr_eq(front, &block))
    {
        state.delivering = false;
        if hr >= 0 {
            state.blocks.pop_front();
        }
    }
    hr
}

unsafe extern "win64" fn mf_in_status(this: usize, id: u32, out: *mut u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let owner = obj_from_mft(this);
    if !ready(owner) {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    out.write_unaligned(if accepts(owner) {
        MFT_INPUT_STATUS_ACCEPT_DATA
    } else {
        0
    });
    S_OK
}
unsafe extern "win64" fn mf_out_status(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let state = ext(obj_from_mft(this)).state.lock().unwrap();
    out.write_unaligned(if state.blocks.is_empty() {
        0
    } else {
        MFT_OUTPUT_STATUS_SAMPLE_READY
    });
    S_OK
}
unsafe extern "win64" fn mf_message(this: usize, msg: u32, _: usize) -> HRESULT {
    let owner = obj_from_mft(this);
    match msg {
        MFT_MESSAGE_COMMAND_FLUSH => reset(owner),
        MFT_MESSAGE_COMMAND_DRAIN => return submit(owner, None, None, false),
        MFT_MESSAGE_NOTIFY_START_OF_STREAM => {
            if ext(owner).state.lock().unwrap().drained {
                reset(owner);
            }
        }
        MFT_MESSAGE_NOTIFY_END_OF_STREAM | 0x10000000 | 0x10000001 => {}
        _ => return E_NOTIMPL,
    }
    S_OK
}
unsafe extern "win64" fn mf_input(this: usize, id: u32, sample: Object, flags: u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }
    if flags != 0 {
        return E_INVALIDARG;
    }
    let owner = obj_from_mft(this);
    if !ready(owner) {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if !accepts(owner) {
        return MF_E_NOTACCEPTING;
    }
    let Some((bytes, time, _)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    submit(owner, Some(&bytes), time, false)
}
unsafe extern "win64" fn mf_output(
    this: usize,
    flags: u32,
    count: u32,
    samples: *mut MftOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    if flags != 0 || count != 1 {
        return E_INVALIDARG;
    }
    if samples.is_null() || status.is_null() {
        return E_POINTER;
    }
    let mut output = samples.read_unaligned();
    if output.dw_stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    status.write_unaligned(0);
    deliver(obj_from_mft(this), false, |block| {
        let hr = write_mf_sample(
            &mut output.p_sample,
            &block.bytes,
            block.time,
            Some(block.duration),
        );
        if hr >= 0 {
            output.dw_status = 0;
            output.p_events = null_mut();
            samples.write_unaligned(output);
        }
        hr
    })
}

unsafe extern "win64" fn dmo_flush_ready(this: usize) -> HRESULT {
    if !ready(obj_from_dmo(this)) {
        return DMO_E_TYPE_NOT_SET;
    }
    dmo_reset(this)
}
unsafe extern "win64" fn dmo_reset(this: usize) -> HRESULT {
    reset(obj_from_dmo(this));
    S_OK
}
unsafe extern "win64" fn dmo_gap(this: usize, id: u32) -> HRESULT {
    if id != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    submit(obj_from_dmo(this), None, None, true)
}
unsafe extern "win64" fn dmo_status(this: usize, id: u32, out: *mut u32) -> HRESULT {
    if id != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let owner = obj_from_dmo(this);
    if !ready(owner) {
        return DMO_E_TYPE_NOT_SET;
    }
    out.write_unaligned(if accepts(owner) {
        DMO_INPUT_STATUSF_ACCEPT_DATA
    } else {
        0
    });
    S_OK
}
unsafe extern "win64" fn dmo_input(
    this: usize,
    id: u32,
    buffer: Object,
    flags: u32,
    time: i64,
    _: i64,
) -> HRESULT {
    if id != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if buffer.is_null() {
        return E_POINTER;
    }
    let owner = obj_from_dmo(this);
    if !ready(owner) {
        return DMO_E_TYPE_NOT_SET;
    }
    if !accepts(owner) {
        return DMO_E_NOTACCEPTING;
    }
    let Some(bytes) = read_dmo_buffer(buffer) else {
        return E_INVALIDARG;
    };
    submit(owner, Some(&bytes), (flags & 2 != 0).then_some(time), true)
}
unsafe extern "win64" fn dmo_output(
    this: usize,
    _: u32,
    count: u32,
    outputs: *mut DmoOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    if count != 1 {
        return E_INVALIDARG;
    }
    if outputs.is_null() {
        return E_POINTER;
    }
    if !status.is_null() {
        status.write_unaligned(0);
    }
    let mut output = outputs.read_unaligned();
    deliver(obj_from_dmo(this), true, |block| {
        let hr = write_dmo_buffer(output.p_buffer, &block.bytes);
        if hr >= 0 {
            output.dw_status = 5 | if block.time.is_some() { 2 } else { 0 };
            output.rt_timestamp = block.time.unwrap_or(0);
            output.rt_timelength = block.duration;
            outputs.write_unaligned(output);
        }
        hr
    })
}

// Specialize only factory-created interfaces. All unchanged entries use
// wmadmod's existing typed implementation, including its type negotiation.
macro_rules! table {
    ($size:literal,$source:ident,$($i:literal=>$method:ident),+ $(,)?)=>{{
        static TABLE:OnceLock<[usize;$size]>=OnceLock::new();
        register_vtable_once(&TABLE,||{
            let mut v=$source().cast::<[usize;$size]>().read_unaligned();
            $(v[$i]=$method as *const () as usize;)+
            v
        })
    }};
}

pub(in crate::misc) unsafe fn create_wine_decoder(
    outer: Object,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    let mut object = null_mut();
    let hr = create_wma_instance(&IID_IUnknown, &mut object);
    if hr < 0 {
        return hr;
    }
    let owner = object.cast::<WmaDecObj>();
    (*owner).vtbl_dmo = table!(24,dmo_vtable,0=>dmo_query,1=>dmo_add,2=>dmo_drop,8=>dmo_input_type,
        9=>dmo_output_type,16=>dmo_flush_ready,17=>dmo_gap,19=>dmo_reset,20=>dmo_status,21=>dmo_input,22=>dmo_output);
    (*owner).vtbl_mft = table!(26,mft_vtable,0=>mft_query,1=>mft_add,2=>mft_drop,
        6=>mf_in_info,7=>mf_out_info,15=>mf_set_input,16=>mf_set_output,17=>mf_current_input,
        19=>mf_in_status,20=>mf_out_status,23=>mf_message,24=>mf_input,25=>mf_output);
    (*owner).vtbl_bag = table!(5,bag_vtable,0=>bag_query,1=>bag_add,2=>bag_drop);
    (*owner).vtbl_props = table!(8,props_vtable,0=>store_query,1=>store_add,2=>store_drop);
    static INNER: OnceLock<[usize; 3]> = OnceLock::new();
    let vtbl = register_vtable_once(&INNER, || {
        [
            inner_qi as *const () as usize,
            inner_add as *const () as usize,
            inner_release as *const () as usize,
        ]
    });
    let identity = (*owner).wine.insert(Box::new(Extension {
        vtbl,
        owner,
        outer,
        state: Mutex::default(),
    }));
    if !outer.is_null() {
        out.write_unaligned((&mut **identity as *mut Extension).cast());
        return S_OK;
    }
    let hr = wma_qi_inner(owner, iid, out);
    wma_release(owner);
    hr
}
