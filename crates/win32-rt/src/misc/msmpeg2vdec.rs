// Ported from Wine 11.23 dlls/msmpeg2vdec/ (LGPL-2.1-or-later)
//! `msmpeg2vdec.dll`: Microsoft H.264 / MPEG-2 Video Decoder MFT
//! (`CLSID_MSH264DecoderMFT`, `CLSID_CMPEG2VidDecoderDS`).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_TYPE_NOT_SET,
};
use crate::misc::mfplat::format_helpers::{
    make_fourcc, mediatype_guid, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_PIXEL_ASPECT_RATIO, MF_VIDEO_FORMAT_I420, MF_VIDEO_FORMAT_IYUV,
    MF_VIDEO_FORMAT_NV12, MF_VIDEO_FORMAT_YUY2, MF_VIDEO_FORMAT_YV12,
};
use crate::misc::mfplat::{
    MFCalculateImageSize, MFCreateAttributes, MFCreateMediaType, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::msauddecmft::IID_IMFTransform;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "?GetSurface@CVIDEOfilter@@QEAAJHPEAEJ@Z",
        ptr: crate::Ptr(cvideo_get_surface as *const ()),
    },
    crate::Export {
        name: "?GetSurfaceSize@CVIDEOfilter@@QEAAJHPEAJ@Z",
        ptr: crate::Ptr(cvideo_get_surface_size as *const ()),
    },
    crate::Export {
        name: "?LoadSurface@CVIDEOfilter@@QEAAJHPEAEK@Z",
        ptr: crate::Ptr(cvideo_load_surface as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs, Subtypes & MFT Attribute GUIDs
// ============================================================================

pub const CLSID_MSH264DecoderMFT: Guid = guid("62ce7e72-4c71-4d20-b15d-452831a87d9d");
pub const CLSID_CMPEG2VidDecoderDS: Guid = guid("212690fb-83e5-4526-8fd7-74478b7939cd");

pub const MF_VIDEO_FORMAT_H264: Guid = mediatype_guid(make_fourcc(b'H', b'2', b'6', b'4'));
pub const MF_VIDEO_FORMAT_H264_ES: Guid = guid("3f40f4f0-5622-4ff8-b6d8-a17a584bee5e");
pub const MF_VIDEO_FORMAT_MPEG2: Guid = guid("e06d8026-db46-11cf-b4d1-00805f6cbbea");

const MF_SA_D3D_AWARE: Guid = guid("eaa35c29-775e-488e-9b61-b3283e49583b");
const MF_SA_D3D11_AWARE: Guid = guid("206b4fc8-fcf9-4c51-afe3-9764369e33a0");
const MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE: Guid = guid("53476a11-3f13-49fb-ac42-ee2733c96741");

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;
const MFT_INPUT_STATUS_ACCEPT_DATA: u32 = 0x0000_0001;
const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;
const MFT_MESSAGE_SET_D3D_MANAGER: u32 = 0x0000_0002;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

const H264_INPUT_SUBTYPES: &[Guid] = &[
    MF_VIDEO_FORMAT_H264,
    MF_VIDEO_FORMAT_H264_ES,
    MF_VIDEO_FORMAT_MPEG2,
];
const H264_OUTPUT_SUBTYPES: &[Guid] = &[
    MF_VIDEO_FORMAT_NV12,
    MF_VIDEO_FORMAT_YV12,
    MF_VIDEO_FORMAT_IYUV,
    MF_VIDEO_FORMAT_I420,
    MF_VIDEO_FORMAT_YUY2,
];

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

// ============================================================================
// Lock-Safe Owned COM Wrapper & MediaType Helpers
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    unsafe fn retain(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            com_call_add_ref(ptr);
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    unsafe fn clone_raw(&self) -> *mut c_void {
        let p = self.as_ptr();
        com_call_add_ref(p);
        p
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

unsafe fn attr_get_guid(obj: *mut c_void, key: &Guid) -> Option<Guid> {
    let mut g = Guid::ZERO;
    if com_call_slot(obj, 10, key as *const Guid as u64, (&mut g as *mut Guid) as u64, 0) >= 0 {
        Some(g)
    } else {
        None
    }
}

unsafe fn attr_get_u64(obj: *mut c_void, key: &Guid) -> Option<u64> {
    let mut v = 0u64;
    if com_call_slot(obj, 8, key as *const Guid as u64, (&mut v as *mut u64) as u64, 0) >= 0 {
        Some(v)
    } else {
        None
    }
}

unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) {
    let _ = com_call_slot(obj, 24, key as *const Guid as u64, val as *const Guid as u64, 0);
}

unsafe fn attr_set_u32(obj: *mut c_void, key: &Guid, val: u32) {
    let _ = com_call_slot(obj, 21, key as *const Guid as u64, val as u64, 0);
}

unsafe fn attr_set_u64(obj: *mut c_void, key: &Guid, val: u64) {
    let _ = com_call_slot(obj, 22, key as *const Guid as u64, val, 0);
}

unsafe fn clone_mt(src: *mut c_void) -> Result<Arc<OwnedCom>, HRESULT> {
    let mut dst: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut dst);
    if hr < 0 || dst.is_null() {
        return Err(if hr < 0 { hr } else { E_OUTOFMEMORY });
    }
    let chr = com_call_slot(src, 32, dst as u64, 0, 0);
    if chr < 0 {
        com_call_release(dst);
        return Err(chr);
    }
    OwnedCom::from_raw(dst).ok_or(E_OUTOFMEMORY)
}

// ============================================================================
// H.264 / MPEG-2 Video Decoder MFT (`IMFTransform`, 26 slots)
// ============================================================================

struct H264MftState {
    input_type: Option<Arc<OwnedCom>>,
    output_type: Option<Arc<OwnedCom>>,
    attributes: Arc<OwnedCom>,
    d3d_manager: Option<Arc<OwnedCom>>,
    width: u32,
    height: u32,
    frame_rate: u64,
    pixel_aspect: u64,
    draining: bool,
    pending_input: VecDeque<Arc<OwnedCom>>,
}

#[repr(C)]
struct H264DecoderMftObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<H264MftState>,
}

#[inline]
unsafe fn h264_ref<'a>(this: usize) -> Option<&'a H264DecoderMftObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const H264DecoderMftObj))
    }
}

unsafe extern "win64" fn h264_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFTransform {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn h264_add_ref(this: usize) -> u32 {
    h264_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn h264_release(this: usize) -> u32 {
    let Some(obj) = h264_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut H264DecoderMftObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn h264_get_stream_limits(
    this: usize,
    p_in_min: *mut u32,
    p_in_max: *mut u32,
    p_out_min: *mut u32,
    p_out_max: *mut u32,
) -> HRESULT {
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_in_min.is_null() || p_in_max.is_null() || p_out_min.is_null() || p_out_max.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_in_min, 1);
    std::ptr::write_unaligned(p_in_max, 1);
    std::ptr::write_unaligned(p_out_min, 1);
    std::ptr::write_unaligned(p_out_max, 1);
    S_OK
}

unsafe extern "win64" fn h264_get_stream_count(
    this: usize,
    pc_in: *mut u32,
    pc_out: *mut u32,
) -> HRESULT {
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pc_in, 1);
    std::ptr::write_unaligned(pc_out, 1);
    S_OK
}

unsafe extern "win64" fn h264_get_stream_ids(
    _this: usize,
    _in_sz: u32,
    _p_in: *mut u32,
    _out_sz: u32,
    _p_out: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_get_input_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    std::ptr::write_bytes(p_info, 0, 24);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0x0000_0001); // MFT_INPUT_STREAM_WHOLE_SAMPLES
    S_OK
}

unsafe extern "win64" fn h264_get_output_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let (w, h, out_mt) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.width.max(16), st.height.max(16), st.output_type.clone())
    };
    let subtype = out_mt
        .and_then(|m| attr_get_guid(m.as_ptr(), &MF_MT_SUBTYPE))
        .unwrap_or(MF_VIDEO_FORMAT_NV12);
    let mut img_size = w.saturating_mul(h).saturating_mul(3) / 2;
    let _ = MFCalculateImageSize(&subtype, w, h, &mut img_size);
    std::ptr::write_unaligned(p_info as *mut u32, 0x0000_0003); // WHOLE_SAMPLES | SINGLE_SAMPLE_PER_BUFFER
    std::ptr::write_unaligned(p_info.add(4) as *mut u32, img_size);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0);
    S_OK
}

unsafe extern "win64" fn h264_get_attributes(this: usize, pp_attrs: *mut *mut c_void) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    let attrs = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).attributes);
    std::ptr::write_unaligned(pp_attrs, attrs.clone_raw());
    S_OK
}

unsafe extern "win64" fn h264_get_stream_attrs(
    _this: usize,
    _id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn h264_delete_input_stream(_this: usize, _id: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_add_input_streams(
    _this: usize,
    _c_streams: u32,
    _p_ids: *const u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_get_input_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(subtype) = H264_INPUT_SUBTYPES.get(type_index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 || mt.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    attr_set_guid(mt, &MF_MT_SUBTYPE, subtype);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn h264_get_output_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let (w, h, fr, par) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        (st.width, st.height, st.frame_rate, st.pixel_aspect)
    };
    let Some(&subtype) = H264_OUTPUT_SUBTYPES.get(type_index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 || mt.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    attr_set_guid(mt, &MF_MT_SUBTYPE, &subtype);
    attr_set_u64(mt, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));
    attr_set_u64(mt, &MF_MT_FRAME_RATE, fr);
    attr_set_u64(mt, &MF_MT_PIXEL_ASPECT_RATIO, par);
    attr_set_u32(mt, &MF_MT_INTERLACE_MODE, 2); // MFVideoInterlace_Progressive
    attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    attr_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn h264_set_input_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let (old_in, old_out) = {
                let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                (st.input_type.take(), st.output_type.take())
            };
            drop(old_in);
            drop(old_out);
        }
        return S_OK;
    }
    let major = attr_get_guid(p_type, &MF_MT_MAJOR_TYPE);
    let subtype = attr_get_guid(p_type, &MF_MT_SUBTYPE);
    if major != Some(MF_MEDIA_TYPE_VIDEO)
        || !subtype.is_some_and(|s| H264_INPUT_SUBTYPES.contains(&s))
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let fs = attr_get_u64(p_type, &MF_MT_FRAME_SIZE).unwrap_or((1280u64 << 32) | 720);
    let fr = attr_get_u64(p_type, &MF_MT_FRAME_RATE).unwrap_or((30u64 << 32) | 1);
    let par = attr_get_u64(p_type, &MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1u64 << 32) | 1);
    let cloned = match clone_mt(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.width = ((fs >> 32) as u32).max(16);
        st.height = ((fs & 0xFFFF_FFFF) as u32).max(16);
        st.frame_rate = fr;
        st.pixel_aspect = par;
        st.input_type.replace(cloned)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn h264_set_output_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let old = obj
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .output_type
                .take();
            drop(old);
        }
        return S_OK;
    }
    if obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_type
        .is_none()
    {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let major = attr_get_guid(p_type, &MF_MT_MAJOR_TYPE);
    let subtype = attr_get_guid(p_type, &MF_MT_SUBTYPE);
    if major != Some(MF_MEDIA_TYPE_VIDEO)
        || !subtype.is_some_and(|s| H264_OUTPUT_SUBTYPES.contains(&s))
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let cloned = match clone_mt(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_type
        .replace(cloned);
    drop(old);
    S_OK
}

unsafe extern "win64" fn h264_get_input_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match clone_mt(mt.as_ptr()) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn h264_get_output_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match clone_mt(mt.as_ptr()) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn h264_get_input_status(
    this: usize,
    stream_id: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let flags = if st.input_type.is_some() && st.output_type.is_some() && !st.draining {
        MFT_INPUT_STATUS_ACCEPT_DATA
    } else {
        0
    };
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn h264_get_output_status(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_flags, 0);
    S_OK
}

unsafe extern "win64" fn h264_set_output_bounds(
    _this: usize,
    _lower: i64,
    _upper: i64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_process_event(
    _this: usize,
    _stream_id: u32,
    _p_event: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_process_message(
    this: usize,
    msg: u32,
    param: usize,
) -> HRESULT {
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if msg == MFT_MESSAGE_SET_D3D_MANAGER {
        let new_mgr = OwnedCom::retain(param as *mut c_void);
        let old_mgr = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut st.d3d_manager, new_mgr)
        };
        drop(old_mgr);
        return S_OK;
    }
    let dropped: Vec<Arc<OwnedCom>> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match msg {
            MFT_MESSAGE_COMMAND_FLUSH => {
                st.draining = false;
                st.pending_input.drain(..).collect()
            }
            MFT_MESSAGE_COMMAND_DRAIN => {
                st.draining = true;
                Vec::new()
            }
            MFT_MESSAGE_NOTIFY_BEGIN_STREAMING | MFT_MESSAGE_NOTIFY_START_OF_STREAM => {
                st.draining = false;
                Vec::new()
            }
            _ => Vec::new(),
        }
    };
    drop(dropped);
    S_OK
}

unsafe extern "win64" fn h264_process_input(
    this: usize,
    stream_id: u32,
    p_sample: *mut c_void,
    flags: u32,
) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    if flags != 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(sample_owned) = OwnedCom::retain(p_sample) else {
        return E_POINTER;
    };
    let rejected = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() || st.output_type.is_none() {
            Some((MF_E_TRANSFORM_TYPE_NOT_SET, sample_owned))
        } else if st.draining || st.pending_input.len() >= 16 {
            Some((MF_E_NOTACCEPTING, sample_owned))
        } else {
            st.pending_input.push_back(sample_owned);
            None
        }
    };
    if let Some((hr, s)) = rejected {
        drop(s);
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn h264_process_output(
    this: usize,
    _flags: u32,
    c_output_buffers: u32,
    p_output_samples: *mut u8,
    pdw_status: *mut u32,
) -> HRESULT {
    if pdw_status.is_null() || p_output_samples.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status, 0);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if c_output_buffers == 0 {
        return E_INVALIDARG;
    }
    let popped = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() || st.output_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        st.pending_input.pop_front()
    };
    drop(popped);
    MF_E_TRANSFORM_NEED_MORE_INPUT
}

fn h264_mft_vtable() -> &'static [usize; 26] {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            h264_qi as *const () as usize,
            h264_add_ref as *const () as usize,
            h264_release as *const () as usize,
            h264_get_stream_limits as *const () as usize,
            h264_get_stream_count as *const () as usize,
            h264_get_stream_ids as *const () as usize,
            h264_get_input_stream_info as *const () as usize,
            h264_get_output_stream_info as *const () as usize,
            h264_get_attributes as *const () as usize,
            h264_get_stream_attrs as *const () as usize,
            h264_get_stream_attrs as *const () as usize,
            h264_delete_input_stream as *const () as usize,
            h264_add_input_streams as *const () as usize,
            h264_get_input_available_type as *const () as usize,
            h264_get_output_available_type as *const () as usize,
            h264_set_input_type as *const () as usize,
            h264_set_output_type as *const () as usize,
            h264_get_input_current_type as *const () as usize,
            h264_get_output_current_type as *const () as usize,
            h264_get_input_status as *const () as usize,
            h264_get_output_status as *const () as usize,
            h264_set_output_bounds as *const () as usize,
            h264_process_event as *const () as usize,
            h264_process_message as *const () as usize,
            h264_process_input as *const () as usize,
            h264_process_output as *const () as usize,
        ])
    })
}

unsafe fn create_h264_decoder_mft(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let mut attrs: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs, 8);
    if hr < 0 || attrs.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_u32(attrs, &MF_SA_D3D_AWARE, 1);
    attr_set_u32(attrs, &MF_SA_D3D11_AWARE, 1);
    attr_set_u32(attrs, &MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE, 1);
    let Some(attrs_owned) = OwnedCom::from_raw(attrs) else {
        return E_OUTOFMEMORY;
    };
    let obj = Box::new(H264DecoderMftObj {
        vtbl: h264_mft_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(H264MftState {
            input_type: None,
            output_type: None,
            attributes: attrs_owned,
            d3d_manager: None,
            width: 1280,
            height: 720,
            frame_rate: (30u64 << 32) | 1,
            pixel_aspect: (1u64 << 32) | 1,
            draining: false,
            pending_input: VecDeque::new(),
        }),
    });
    let ptr = Box::into_raw(obj) as *mut c_void;
    let qhr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    qhr
}

// ============================================================================
// IClassFactory & CVIDEOfilter C++ Mangled Exports
// ============================================================================

#[repr(C)]
struct H264FactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if this == 0 {
        return E_INVALIDARG;
    }
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        (*(this as *const H264FactoryObj)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    if this == 0 {
        0
    } else {
        (*(this as *const H264FactoryObj)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    let prev = (*(this as *const H264FactoryObj)).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut H264FactoryObj);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn cf_create_instance(
    _this: usize,
    p_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_h264_decoder_mft(riid, ppv)
}
unsafe extern "win64" fn cf_lock_server(_this: usize, f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn h264_cf_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn cvideo_get_surface(
    _this: *mut c_void,
    _idx: i32,
    _buf: *mut u8,
    _len: i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cvideo_get_surface_size(
    _this: *mut c_void,
    _idx: i32,
    p_size: *mut i32,
) -> HRESULT {
    if !p_size.is_null() {
        std::ptr::write_unaligned(p_size, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cvideo_load_surface(
    _this: *mut c_void,
    _idx: i32,
    _buf: *mut u8,
    _len: u32,
) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// Exported Functions (`msmpeg2vdec.dll`)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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
        return E_INVALIDARG;
    };
    if clsid != CLSID_MSH264DecoderMFT && clsid != CLSID_CMPEG2VidDecoderDS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = Box::new(H264FactoryObj {
        vtbl: h264_cf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
    });
    let ptr = Box::into_raw(obj) as *mut c_void;
    let hr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn GetH264DecoderFunctionTable(pp_table: *mut *mut c_void) -> HRESULT {
    if !pp_table.is_null() {
        write_null_out(pp_table);
    }
    E_NOTIMPL
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_decoder_mft_negotiation_and_d3d_attributes() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut tbl: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetH264DecoderFunctionTable(&mut tbl), E_NOTIMPL);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSH264DecoderMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // Check D3D11 aware attribute
            let mut attrs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 8, (&mut attrs as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            let mut d3d11 = 0u32;
            assert_eq!(
                com_call_slot(
                    attrs,
                    7,
                    &MF_SA_D3D11_AWARE as *const Guid as u64,
                    (&mut d3d11 as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(d3d11, 1);

            // Configure H264 1920x1080 input -> verify NV12 output preserves dimensions
            let mut in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 13, 0, 0, (&mut in_mt as *mut *mut c_void) as u64),
                S_OK
            );
            attr_set_u64(in_mt, &MF_MT_FRAME_SIZE, (1920u64 << 32) | 1080);
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);

            let mut out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 0, (&mut out_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(attr_get_guid(out_mt, &MF_MT_SUBTYPE), Some(MF_VIDEO_FORMAT_NV12));
            assert_eq!(
                attr_get_u64(out_mt, &MF_MT_FRAME_SIZE),
                Some((1920u64 << 32) | 1080)
            );
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);

            let mut out_info = [0u8; 12];
            assert_eq!(
                com_call_slot(mft, 7, 0, out_info.as_mut_ptr() as u64, 0),
                S_OK
            );
            let cb_size = u32::from_le_bytes([out_info[4], out_info[5], out_info[6], out_info[7]]);
            assert_eq!(cb_size, 1920 * 1080 * 3 / 2);

            com_call_release(out_mt);
            com_call_release(in_mt);
            com_call_release(attrs);
            com_call_release(mft);
            com_call_release(cf);
        }
    }
}
