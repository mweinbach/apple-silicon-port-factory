//! Synchronous, single-sample IMFTransform adapted from Wine 12.0-rc2
//! dlls/mf/copier.c. Copyright 2020 Nikolay Sivov for CodeWeavers.
//! LGPL-2.1-or-later.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use super::source_reader::{
    clone_media_type, IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET,
};
use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr,
    Guid,
};
use crate::misc::mfplat::format_helpers::{
    MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_SIZE,
};
use crate::misc::mfplat::{
    MFCalculateImageSize, MFCreateAttributes, MFCreateMediaType, E_UNEXPECTED,
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES,
    MF_E_NO_SAMPLE_DURATION, MF_E_NO_SAMPLE_TIMESTAMP, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK};

const MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE: Guid = guid("53476a11-3f13-49fb-ac42-ee2733c96741");
const MFT_SET_TYPE_TEST_ONLY: u32 = 1;
const MF_E_TRANSFORM_CANNOT_CHANGE_MEDIATYPE_WHILE_PROCESSING: HRESULT = 0xC00D_6D74u32 as HRESULT;
const MF_E_UNEXPECTED: HRESULT = 0xC00D_36BBu32 as HRESULT;

struct Format {
    media_type: ComPtr,
    subtype: Guid,
    frame_size: u64,
    size: u32,
}

#[derive(Default)]
struct State {
    input: Option<Arc<Format>>,
    output: Option<Arc<Format>>,
    sample: Option<ComPtr>,
}

struct Copier {
    attrs: ComPtr,
    state: Mutex<State>,
}

type Transform = ComObj<Copier>;

fn checked(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

impl Copier {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

unsafe extern "win64" fn query_interface(
    this: *mut Transform,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFTransform])
}

unsafe extern "win64" fn stream_limits(
    _: *mut Transform,
    min_in: *mut u32,
    max_in: *mut u32,
    min_out: *mut u32,
    max_out: *mut u32,
) -> HRESULT {
    let outputs = [min_in, max_in, min_out, max_out];
    if outputs.iter().any(|p| p.is_null()) {
        return E_POINTER;
    }
    for output in outputs {
        output.write_unaligned(1);
    }
    S_OK
}

unsafe extern "win64" fn stream_count(
    _: *mut Transform,
    inputs: *mut u32,
    outputs: *mut u32,
) -> HRESULT {
    if inputs.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    inputs.write_unaligned(1);
    outputs.write_unaligned(1);
    S_OK
}

// With fixed, sequential stream IDs, the IMFTransform contract specifies
// E_NOTIMPL for custom ID enumeration and optional stream management methods.
unsafe extern "win64" fn stream_ids(
    _: *mut Transform,
    _: u32,
    _: *mut u32,
    _: u32,
    _: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

#[derive(Default)]
#[repr(C)]
struct InputStreamInfo {
    max_latency: i64,
    flags: u32,
    size: u32,
    max_lookahead: u32,
    alignment: u32,
}
const _: () = assert!(std::mem::size_of::<InputStreamInfo>() == 24);

unsafe extern "win64" fn input_info(
    this: *mut Transform,
    id: u32,
    out: *mut InputStreamInfo,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let size = Transform::inner(this)
        .lock()
        .input
        .as_ref()
        .map_or(0, |f| f.size);
    out.write_unaligned(InputStreamInfo {
        size,
        ..Default::default()
    });
    S_OK
}

unsafe extern "win64" fn output_info(
    this: *mut Transform,
    id: u32,
    out: *mut MftOutputStreamInfo,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let state = Transform::inner(this).lock();
    let size = state
        .output
        .as_ref()
        .or(state.input.as_ref())
        .map_or(0, |f| f.size);
    out.write_unaligned(MftOutputStreamInfo {
        cb_size: size,
        ..Default::default()
    });
    S_OK
}

unsafe extern "win64" fn attributes(this: *mut Transform, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(Transform::inner(this).attrs.clone().into_raw());
    S_OK
}

unsafe extern "win64" fn stream_attrs(_: *mut Transform, _: u32, _: *mut *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn delete_input(_: *mut Transform, _: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn add_inputs(_: *mut Transform, _: u32, _: *mut u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn input_available(
    _: *mut Transform,
    id: u32,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let major = match index {
        0 => MF_MEDIA_TYPE_VIDEO,
        1 => MF_MEDIA_TYPE_AUDIO,
        _ => return MF_E_NO_MORE_TYPES,
    };
    if out.is_null() {
        return E_POINTER;
    }
    let mut mt = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 {
        return hr;
    }
    let Some(mt) = ComPtr::from_raw(mt) else {
        return E_UNEXPECTED;
    };
    let hr = com_call_slot(
        mt.as_ptr(),
        24,
        &MF_MT_MAJOR_TYPE as *const Guid as u64,
        &major as *const Guid as u64,
        0,
    );
    if hr >= 0 {
        out.write_unaligned(mt.into_raw());
    }
    hr
}

// Return independent copies of negotiated types. Pin the snapshot via Arc so
// copying attributes (which may AddRef guest objects) never holds our mutex.
unsafe fn return_type(
    format: Option<Arc<Format>>,
    out: *mut *mut c_void,
    missing: HRESULT,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(format) = format else {
        return missing;
    };
    match clone_media_type(format.media_type.as_ptr()) {
        Ok(mt) => {
            out.write_unaligned(mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn output_available(
    this: *mut Transform,
    id: u32,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if index != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    let format = {
        let state = Transform::inner(this).lock();
        state.input.as_ref().or(state.output.as_ref()).cloned()
    };
    return_type(format, out, MF_E_NO_MORE_TYPES)
}

unsafe fn video_format(media_type: *mut c_void) -> Result<Format, HRESULT> {
    let media_type = ComPtr::from_raw(clone_media_type(media_type)?).ok_or(E_UNEXPECTED)?;
    let mt = media_type.as_ptr();
    let mut major = Guid::ZERO;
    checked(com_call_slot(mt, 33, &mut major as *mut Guid as u64, 0, 0))?;
    // Wine enumerates both major types but its copier cannot negotiate audio.
    if major == MF_MEDIA_TYPE_AUDIO {
        log::debug!(target: "mf", "MFCreateSampleCopierMFT cannot negotiate audio");
        return Err(E_NOTIMPL);
    }
    if major != MF_MEDIA_TYPE_VIDEO {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let mut subtype = Guid::ZERO;
    checked(com_call_slot(
        mt,
        10,
        &MF_MT_SUBTYPE as *const Guid as u64,
        &mut subtype as *mut Guid as u64,
        0,
    ))?;
    let mut frame_size = 0u64;
    checked(com_call_slot(
        mt,
        8,
        &MF_MT_FRAME_SIZE as *const Guid as u64,
        &mut frame_size as *mut u64 as u64,
        0,
    ))?;
    let mut size = 0;
    checked(MFCalculateImageSize(
        &subtype,
        (frame_size >> 32) as u32,
        frame_size as u32,
        &mut size,
    ))?;
    if size == 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    Ok(Format {
        media_type,
        subtype,
        frame_size,
        size,
    })
}

unsafe fn set_type(
    this: *mut Transform,
    input: bool,
    id: u32,
    media_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags & !MFT_SET_TYPE_TEST_ONLY != 0 {
        return E_INVALIDARG;
    }
    let next = if media_type.is_null() {
        None
    } else {
        match video_format(media_type) {
            Ok(format) => Some(Arc::new(format)),
            Err(hr) => return hr,
        }
    };
    let replaced = {
        let mut state = Transform::inner(this).lock();
        if !input {
            if let (Some(src), Some(dst)) = (&state.input, &next) {
                if src.subtype != dst.subtype || src.frame_size != dst.frame_size {
                    // The copier has no conversion or scaling capability.
                    return MF_E_INVALIDMEDIATYPE;
                }
            }
        }
        if flags & MFT_SET_TYPE_TEST_ONLY != 0 {
            return S_OK;
        }
        if state.sample.is_some() && (input || state.output.is_some()) {
            return MF_E_TRANSFORM_CANNOT_CHANGE_MEDIATYPE_WHILE_PROCESSING;
        }
        if input {
            (
                std::mem::replace(&mut state.input, next),
                state.output.take(),
            )
        } else {
            (None, std::mem::replace(&mut state.output, next))
        }
    };
    drop(replaced);
    S_OK
}

unsafe extern "win64" fn set_input(
    this: *mut Transform,
    id: u32,
    mt: *mut c_void,
    flags: u32,
) -> HRESULT {
    set_type(this, true, id, mt, flags)
}

unsafe extern "win64" fn set_output(
    this: *mut Transform,
    id: u32,
    mt: *mut c_void,
    flags: u32,
) -> HRESULT {
    set_type(this, false, id, mt, flags)
}

unsafe extern "win64" fn input_current(
    this: *mut Transform,
    id: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let format = Transform::inner(this).lock().input.clone();
    return_type(format, out, MF_E_TRANSFORM_TYPE_NOT_SET)
}

unsafe extern "win64" fn output_current(
    this: *mut Transform,
    id: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let format = Transform::inner(this).lock().output.clone();
    return_type(format, out, MF_E_TRANSFORM_TYPE_NOT_SET)
}

unsafe extern "win64" fn input_status(this: *mut Transform, id: u32, flags: *mut u32) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    let state = Transform::inner(this).lock();
    if state.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    flags.write_unaligned(u32::from(state.sample.is_none()));
    S_OK
}

unsafe extern "win64" fn output_status(this: *mut Transform, flags: *mut u32) -> HRESULT {
    if flags.is_null() {
        return E_POINTER;
    }
    let state = Transform::inner(this).lock();
    if state.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    flags.write_unaligned(u32::from(state.sample.is_some()));
    S_OK
}

unsafe extern "win64" fn output_bounds(_: *mut Transform, _: i64, _: i64) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn process_event(_: *mut Transform, _: u32, _: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn process_message(this: *mut Transform, message: u32, _: usize) -> HRESULT {
    match message {
        MFT_MESSAGE_COMMAND_FLUSH => {
            let pending = Transform::inner(this).lock().sample.take();
            drop(pending);
            S_OK
        }
        // A synchronous copier has no deferred tails or streaming resources.
        MFT_MESSAGE_COMMAND_DRAIN | 0x1000_0000..=0x1000_0005 => S_OK,
        _ => E_NOTIMPL,
    }
}

unsafe extern "win64" fn process_input(
    this: *mut Transform,
    id: u32,
    sample: *mut c_void,
    flags: u32,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags != 0 {
        return E_INVALIDARG;
    }
    let Some(sample) = ComPtr::retain(sample) else {
        return E_POINTER;
    };
    let mut state = Transform::inner(this).lock();
    if state.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if state.sample.is_some() {
        return MF_E_NOTACCEPTING;
    }
    state.sample = Some(sample);
    S_OK
}

unsafe fn copy_sample(src: *mut c_void, dst: *mut c_void) -> Result<(), HRESULT> {
    // IMFSample::ConvertToContiguousBuffer and GetBufferByIndex. Hold both
    // references while copying so shared buffers are safe and failures propagate.
    let mut source: *mut c_void = std::ptr::null_mut();
    checked(com_call_slot(
        src,
        41,
        &mut source as *mut *mut c_void as u64,
        0,
        0,
    ))?;
    let source = ComPtr::from_raw(source).ok_or(E_UNEXPECTED)?;
    let mut target: *mut c_void = std::ptr::null_mut();
    checked(com_call_slot(
        dst,
        40,
        0,
        &mut target as *mut *mut c_void as u64,
        0,
    ))?;
    let target = ComPtr::from_raw(target).ok_or(E_UNEXPECTED)?;
    if source.as_ptr() != target.as_ptr() {
        // IMFSample::CopyToBuffer copies only the current length, never the capacity.
        if com_call_slot(src, 46, target.as_ptr() as u64, 0, 0) < 0 {
            return Err(MF_E_UNEXPECTED);
        }
    }
    if src == dst {
        return Ok(());
    }
    checked(com_call_slot(src, 32, dst as u64, 0, 0))?;
    for (get, set, missing) in [
        (35, 36, MF_E_NO_SAMPLE_TIMESTAMP),
        (37, 38, MF_E_NO_SAMPLE_DURATION),
    ] {
        let mut value = 0i64;
        let hr = com_call_slot(src, get, &mut value as *mut i64 as u64, 0, 0);
        if hr != missing {
            checked(hr)?;
            checked(com_call_slot(dst, set, value as u64, 0, 0))?;
        }
    }
    let mut flags = 0u32;
    checked(com_call_slot(src, 33, &mut flags as *mut u32 as u64, 0, 0))?;
    checked(com_call_slot(dst, 34, flags as u64, 0, 0))
}

unsafe extern "win64" fn process_output(
    this: *mut Transform,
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
    status.write_unaligned(0);
    std::ptr::addr_of_mut!((*buffers).dw_status).write_unaligned(0);
    std::ptr::addr_of_mut!((*buffers).p_events).write_unaligned(std::ptr::null_mut());
    let dest = std::ptr::addr_of!((*buffers).p_sample).read_unaligned();
    let sample = {
        let mut state = Transform::inner(this).lock();
        if state.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if dest.is_null() && state.sample.is_some() {
            return E_INVALIDARG;
        }
        state.sample.take()
    };
    // Removing the queued sample before entering external COM also prevents
    // reentrant ProcessOutput from consuming the same input a second time.
    let Some(sample) = sample else {
        return MF_E_TRANSFORM_NEED_MORE_INPUT;
    };
    copy_sample(sample.as_ptr(), dest).err().unwrap_or(S_OK)
}

pub(super) unsafe fn create(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let mut attrs = std::ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs, 1);
    if hr < 0 {
        return hr;
    }
    let Some(attrs) = ComPtr::from_raw(attrs) else {
        return E_UNEXPECTED;
    };
    let hr = com_call_slot(
        attrs.as_ptr(),
        21,
        &MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE as *const Guid as u64,
        1,
        0,
    );
    if hr < 0 {
        return hr;
    }
    static VTABLE: OnceLock<[usize; 26]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            query_interface as *const () as usize,
            com_add_ref::<Copier> as *const () as usize,
            com_release::<Copier> as *const () as usize,
            stream_limits as *const () as usize,
            stream_count as *const () as usize,
            stream_ids as *const () as usize,
            input_info as *const () as usize,
            output_info as *const () as usize,
            attributes as *const () as usize,
            stream_attrs as *const () as usize,
            stream_attrs as *const () as usize,
            delete_input as *const () as usize,
            add_inputs as *const () as usize,
            input_available as *const () as usize,
            output_available as *const () as usize,
            set_input as *const () as usize,
            set_output as *const () as usize,
            input_current as *const () as usize,
            output_current as *const () as usize,
            input_status as *const () as usize,
            output_status as *const () as usize,
            output_bounds as *const () as usize,
            process_event as *const () as usize,
            process_message as *const () as usize,
            process_input as *const () as usize,
            process_output as *const () as usize,
        ]
    });
    let copier = Copier {
        attrs,
        state: Mutex::new(State::default()),
    };
    out.write_unaligned(Transform::new(vt, copier).cast());
    S_OK
}
