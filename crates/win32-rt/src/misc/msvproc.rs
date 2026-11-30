// Ported from Wine 11.23 dlls/msvproc/ (LGPL-2.1-or-later)

//! `msvproc.dll`: Microsoft Video Processor Media Foundation Transform
//! (`CLSID_VideoProcessorMFT`).
//!
//! Exports `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Implements a full 26-slot `IMFTransform` performing
//! pure-Rust video color space conversion and bilinear scaling across RGB/YUV
//! pixel formats (reusing `colorcnv` and `vidreszr`), plus D3D/D3D11 awareness
//! attributes (`MF_SA_D3D_AWARE`, `MF_SA_D3D11_AWARE`) and
//! `MFT_MESSAGE_SET_D3D_MANAGER`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    create_video_mf_media_type, decode_frame_to_rgba, encode_rgba_to_frame, mf_attr_set_guid,
    mf_attr_set_u32, parse_video_mf_media_type, read_mf_sample, write_mf_sample,
    MftInputStreamInfo, VideoPixelFormat, VideoStreamSpec, CLASS_E_CLASSNOTAVAILABLE,
    CLASS_E_NOAGGREGATION, MFT_INPUT_STATUS_ACCEPT_DATA, MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER, MFT_INPUT_STREAM_WHOLE_SAMPLES,
    MFT_OUTPUT_STATUS_SAMPLE_READY, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE, MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER,
    MFT_OUTPUT_STREAM_WHOLE_SAMPLES, MFT_SET_TYPE_TEST_ONLY,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_FLUSH,
};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO;
use crate::misc::mfplat::{
    MFCreateAttributes, MFCreateMediaType, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING,
    MF_E_NO_MORE_TYPES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::vidreszr::bilinear_resize_rgba;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_VideoProcessorMFT: Guid = guid("88753b26-5b24-49bd-b2e7-0c445c78c982");

const MF_SA_D3D_AWARE: Guid = guid("eaa35c29-775e-488e-9b61-b3283e49583b");
const MF_SA_D3D11_AWARE: Guid = guid("206b4fc8-fcf9-4c51-afe3-9764369e33a0");
const MFSAMPLE_EXTENSION_CLEAN_POINT: Guid = guid("9cdf01d8-a0f0-43ba-b077-eaa06cbd728a");

const MFT_MESSAGE_SET_D3D_MANAGER: u32 = 0x0000_0002;
const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x0000_0100;

const XVP_FORMATS: &[VideoPixelFormat] = &[
    VideoPixelFormat::Iyuv,
    VideoPixelFormat::Yv12,
    VideoPixelFormat::Nv12,
    VideoPixelFormat::Uyvy,
    VideoPixelFormat::Yuy2,
    VideoPixelFormat::Ayuv,
    VideoPixelFormat::Argb32,
    VideoPixelFormat::Rgb32,
    VideoPixelFormat::Rgb24,
    VideoPixelFormat::I420,
    VideoPixelFormat::Rgb555,
    VideoPixelFormat::Rgb565,
];

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Lock-Safe Owned COM Pointer Wrapper
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn from_raw(p: *mut c_void) -> Option<Arc<Self>> {
        if p.is_null() {
            None
        } else {
            Some(Arc::new(Self(p as usize)))
        }
    }

    unsafe fn retain(p: *mut c_void) -> Option<Arc<Self>> {
        if p.is_null() {
            None
        } else {
            com_call_add_ref(p);
            Some(Arc::new(Self(p as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// VideoProcessorMFT (`IMFTransform`, 26 slots)
// ============================================================================

struct PendingFrame {
    rgba: Vec<u8>,
    src_w: usize,
    src_h: usize,
    rc_source: [i32; 4],
    timestamp: Option<i64>,
    duration: Option<i64>,
}

struct VideoProcState {
    attributes: Option<Arc<OwnedCom>>,
    output_attributes: Option<Arc<OwnedCom>>,
    device_manager: Option<Arc<OwnedCom>>,
    input: Option<VideoStreamSpec>,
    output: Option<VideoStreamSpec>,
    pending: Option<PendingFrame>,
}

struct VideoProcInner {
    state: Mutex<VideoProcState>,
}

type PVideoProc = *mut ComObj<VideoProcInner>;

fn xvp_vtbl() -> *const usize {
    static V: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xvp_qi as *const () as usize,
            com_add_ref::<VideoProcInner> as *const () as usize,
            xvp_release as *const () as usize,
            xvp_get_stream_limits as *const () as usize,
            xvp_get_stream_count as *const () as usize,
            xvp_get_stream_ids as *const () as usize,
            xvp_get_input_stream_info as *const () as usize,
            xvp_get_output_stream_info as *const () as usize,
            xvp_get_attributes as *const () as usize,
            xvp_get_input_stream_attributes as *const () as usize,
            xvp_get_output_stream_attributes as *const () as usize,
            xvp_delete_input_stream as *const () as usize,
            xvp_add_input_streams as *const () as usize,
            xvp_get_input_available_type as *const () as usize,
            xvp_get_output_available_type as *const () as usize,
            xvp_set_input_type as *const () as usize,
            xvp_set_output_type as *const () as usize,
            xvp_get_input_current_type as *const () as usize,
            xvp_get_output_current_type as *const () as usize,
            xvp_get_input_status as *const () as usize,
            xvp_get_output_status as *const () as usize,
            xvp_set_output_bounds as *const () as usize,
            xvp_process_event as *const () as usize,
            xvp_process_message as *const () as usize,
            xvp_process_input as *const () as usize,
            xvp_process_output as *const () as usize,
        ]
    })
}

unsafe fn create_video_processor(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let mut attrs_ptr: *mut c_void = ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs_ptr, 4);
    if hr != S_OK || attrs_ptr.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let _ = mf_attr_set_u32(attrs_ptr, &MF_SA_D3D11_AWARE, 1);
    let _ = mf_attr_set_u32(attrs_ptr, &MF_SA_D3D_AWARE, 1);
    let attrs = OwnedCom::from_raw(attrs_ptr);

    let mut out_attrs_ptr: *mut c_void = ptr::null_mut();
    let hr = MFCreateAttributes(&mut out_attrs_ptr, 2);
    if hr != S_OK || out_attrs_ptr.is_null() {
        drop(attrs);
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let out_attrs = OwnedCom::from_raw(out_attrs_ptr);

    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        xvp_vtbl(),
        VideoProcInner {
            state: Mutex::new(VideoProcState {
                attributes: attrs,
                output_attributes: out_attrs,
                device_manager: None,
                input: None,
                output: None,
                pending: None,
            }),
        },
    );
    let hr = com_call_qi(obj as *mut c_void, iid, out);
    xvp_release(obj);
    hr
}

unsafe extern "win64" fn xvp_qi(
    this: PVideoProc,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFTransform])
}

unsafe extern "win64" fn xvp_release(this: PVideoProc) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (a1, a2, dm) = {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.attributes.take(),
                st.output_attributes.take(),
                st.device_manager.take(),
            )
        };
        drop(dm);
        drop(a2);
        drop(a1);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn xvp_get_stream_limits(
    this: PVideoProc,
    in_min: *mut DWORD,
    in_max: *mut DWORD,
    out_min: *mut DWORD,
    out_max: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if in_min.is_null() || in_max.is_null() || out_min.is_null() || out_max.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(in_min, 1);
    ptr::write_unaligned(in_max, 1);
    ptr::write_unaligned(out_min, 1);
    ptr::write_unaligned(out_max, 1);
    S_OK
}

unsafe extern "win64" fn xvp_get_stream_count(
    this: PVideoProc,
    c_in: *mut DWORD,
    c_out: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if c_in.is_null() || c_out.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(c_in, 1);
    ptr::write_unaligned(c_out, 1);
    S_OK
}

unsafe extern "win64" fn xvp_get_stream_ids(
    _this: PVideoProc,
    _in_sz: DWORD,
    _in_ids: *mut DWORD,
    _out_sz: DWORD,
    _out_ids: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn xvp_get_input_stream_info(
    this: PVideoProc,
    id: DWORD,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let cb_size = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input
        .as_ref()
        .map(|i| i.frame_byte_size() as u32)
        .unwrap_or(0);
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES
                | MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
                | MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
            cb_size,
            cb_max_lookahead: 0,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn xvp_get_output_stream_info(
    this: PVideoProc,
    id: DWORD,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let cb_size = st.output.as_ref().map(|o| o.frame_byte_size() as u32).unwrap_or(0);
    let mut dw_flags = MFT_OUTPUT_STREAM_WHOLE_SAMPLES
        | MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
        | MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE
        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES;
    if st.device_manager.is_some() {
        dw_flags |= MFT_OUTPUT_STREAM_PROVIDES_SAMPLES;
    }
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags,
            cb_size,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn xvp_get_attributes(
    this: PVideoProc,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let held = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attributes
        .clone();
    if let Some(a) = held {
        let p = a.as_ptr();
        com_call_add_ref(p);
        ptr::write_unaligned(pp_attrs, p);
        S_OK
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn xvp_get_input_stream_attributes(
    _this: PVideoProc,
    _id: DWORD,
    pp: *mut *mut c_void,
) -> HRESULT {
    if !pp.is_null() {
        write_null_out(pp);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn xvp_get_output_stream_attributes(
    this: PVideoProc,
    id: DWORD,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let held = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_attributes
        .clone();
    if let Some(a) = held {
        let p = a.as_ptr();
        com_call_add_ref(p);
        ptr::write_unaligned(pp_attrs, p);
        S_OK
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn xvp_delete_input_stream(_this: PVideoProc, _id: DWORD) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn xvp_add_input_streams(
    _this: PVideoProc,
    _c: DWORD,
    _ids: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn xvp_get_input_available_type(
    this: PVideoProc,
    id: DWORD,
    idx: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(&fmt) = XVP_FORMATS.get(idx as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &fmt.mf_subtype());
    ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn xvp_get_output_available_type(
    this: PVideoProc,
    id: DWORD,
    idx: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let inp = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input
        .clone();
    let Some(inp) = inp else {
        return MF_E_NO_MORE_TYPES;
    };
    let sub = if idx == 0 {
        inp.subtype
    } else if let Some(&fmt) = XVP_FORMATS.get((idx - 1) as usize) {
        fmt.mf_subtype()
    } else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &sub);
    ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn xvp_set_input_type(
    this: PVideoProc,
    id: DWORD,
    p_type: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.input = None;
            st.pending = None;
        }
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(p_type) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.input = Some(spec);
    st.pending = None;
    S_OK
}

unsafe extern "win64" fn xvp_set_output_type(
    this: PVideoProc,
    id: DWORD,
    p_type: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.output = None;
            st.pending = None;
        }
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(p_type) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output = Some(spec);
    st.pending = None;
    S_OK
}

unsafe extern "win64" fn xvp_get_input_current_type(
    this: PVideoProc,
    id: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let inp = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input
        .clone();
    let Some(spec) = inp else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn xvp_get_output_current_type(
    this: PVideoProc,
    id: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let out_spec = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output
        .clone();
    let Some(spec) = out_spec else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn xvp_get_input_status(
    this: PVideoProc,
    id: DWORD,
    p_flags: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    ptr::write_unaligned(
        p_flags,
        if st.pending.is_none() { MFT_INPUT_STATUS_ACCEPT_DATA } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn xvp_get_output_status(this: PVideoProc, p_flags: *mut DWORD) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    ptr::write_unaligned(
        p_flags,
        if st.pending.is_some() { MFT_OUTPUT_STATUS_SAMPLE_READY } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn xvp_set_output_bounds(_this: PVideoProc, _l: i64, _u: i64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn xvp_process_event(
    _this: PVideoProc,
    _id: DWORD,
    _e: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn xvp_process_message(
    this: PVideoProc,
    msg: DWORD,
    param: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    match msg {
        MFT_MESSAGE_SET_D3D_MANAGER => {
            let next = OwnedCom::retain(param as *mut c_void);
            let prev = {
                let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut st.device_manager, next)
            };
            drop(prev);
            S_OK
        }
        MFT_MESSAGE_COMMAND_FLUSH => {
            ComObj::inner(this)
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending = None;
            S_OK
        }
        _ => S_OK,
    }
}

unsafe extern "win64" fn xvp_process_input(
    this: PVideoProc,
    id: DWORD,
    sample: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }

    let in_spec = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref inp) = st.input else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.pending.is_some() {
            return MF_E_NOTACCEPTING;
        }
        inp.clone()
    };

    let Some((raw_bytes, ts, dur)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let Some(rgba) = decode_frame_to_rgba(&in_spec, &raw_bytes) else {
        return E_INVALIDARG;
    };

    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.pending = Some(PendingFrame {
        rgba,
        src_w: in_spec.width,
        src_h: in_spec.height,
        rc_source: in_spec.rc_source,
        timestamp: ts,
        duration: dur,
    });
    S_OK
}

unsafe extern "win64" fn xvp_process_output(
    this: PVideoProc,
    _flags: DWORD,
    count: DWORD,
    p_output: *mut MftOutputDataBuffer,
    p_status: *mut DWORD,
) -> HRESULT {
    if !p_status.is_null() {
        ptr::write_unaligned(p_status, 0);
    }
    if this.is_null() || count != 1 {
        return E_INVALIDARG;
    }
    if p_output.is_null() {
        return E_POINTER;
    }

    let (frame, out_spec) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(out_s) = st.output.clone() else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if st.input.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        let Some(f) = st.pending.take() else {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        };
        (f, out_s)
    };

    let Some(resized) = bilinear_resize_rgba(
        &frame.rgba,
        frame.src_w,
        frame.src_h,
        frame.rc_source,
        out_spec.width,
        out_spec.height,
    ) else {
        return E_INVALIDARG;
    };

    let mut encoded = vec![0u8; out_spec.frame_byte_size()];
    if !encode_rgba_to_frame(&out_spec, &resized, &mut encoded) {
        return E_INVALIDARG;
    }

    let mut out_buf = ptr::read_unaligned(p_output);
    out_buf.dw_status = 0;
    let hr = write_mf_sample(
        &mut out_buf.p_sample,
        &encoded,
        frame.timestamp,
        frame.duration,
    );
    if hr != S_OK {
        return hr;
    }
    if !out_buf.p_sample.is_null() {
        let _ = mf_attr_set_u32(out_buf.p_sample, &MFSAMPLE_EXTENSION_CLEAN_POINT, 1);
    }
    ptr::write_unaligned(p_output, out_buf);
    S_OK
}

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct ClassFactoryInner;
type PCF = *mut ComObj<ClassFactoryInner>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: PCF) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: PCF,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    create_video_processor(&iid, ppv)
}

unsafe extern "win64" fn cf_lock_server(this: PCF, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_VideoProcessorMFT {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), ClassFactoryInner);
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::colorcnv::{mf_attr_get_u32, mf_attr_set_u64};
    use crate::misc::mfplat::format_helpers::{
        MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_NV12, MF_VIDEO_FORMAT_RGB32,
    };

    #[test]
    fn scale_and_convert_nv12_to_rgb32() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_VideoProcessorMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IMFTransform as *const Guid) as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // Verify MF_SA_D3D11_AWARE == 1 in attributes
            let mut attrs: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 8, (&mut attrs as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            assert_eq!(mf_attr_get_u32(attrs, &MF_SA_D3D11_AWARE), Some(1));
            com_call_release(attrs);

            // Set 4x4 NV12 input, 8x8 RGB32 output
            let mut in_mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut in_mt), S_OK);
            let _ = mf_attr_set_guid(in_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = mf_attr_set_guid(in_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);
            let _ = mf_attr_set_u64(in_mt, &MF_MT_FRAME_SIZE, (4u64 << 32) | 4);
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);
            com_call_release(in_mt);

            let mut out_mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut out_mt), S_OK);
            let _ = mf_attr_set_guid(out_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = mf_attr_set_guid(out_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            let _ = mf_attr_set_u64(out_mt, &MF_MT_FRAME_SIZE, (8u64 << 32) | 8);
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);
            com_call_release(out_mt);

            // Feed 4x4 bright gray NV12 frame (Y=200, UV=128)
            let mut nv12 = vec![200u8; 16];
            nv12.extend_from_slice(&[128u8; 8]);
            let mut in_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_samp, &nv12, Some(50_000), Some(166_667)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_samp as u64, 0), S_OK);
            com_call_release(in_samp);

            let mut odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            let mut status = 0u32;
            let hr = crate::com::com_call_slot_raw(
                mft,
                25,
                &[
                    0,
                    1,
                    (&mut odb as *mut MftOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            let (rgb32, ts, dur) = read_mf_sample(odb.p_sample).unwrap();
            assert_eq!(rgb32.len(), 8 * 8 * 4);
            assert_eq!(ts, Some(50_000));
            assert_eq!(dur, Some(166_667));
            // Bright gray -> R/G/B channels should be > 180
            assert!(rgb32[0] > 180 && rgb32[1] > 180 && rgb32[2] > 180);

            com_call_release(odb.p_sample);
            com_call_release(mft);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
