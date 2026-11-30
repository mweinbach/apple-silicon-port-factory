// Ported from Wine 11.23 dlls/wmvdecod/ (LGPL-2.1-or-later)
//! `wmvdecod.dll`: Windows Media Video / VC-1 Decoder MFT & DMO
//! (`CLSID_WMVDecoderMFT` / `CLSID_CWMVDecMediaObject`).
//!
//! Implements both `IMFTransform` (26 slots) and DirectX Media Object `IMediaObject`
//! (24 slots) on the same COM object for WMV1/WMV2/WMV3/WMVP/WVP2/WMVR/WMVA/WVC1/VC1S.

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
    make_fourcc, mediatype_guid, MEDIASUBTYPE_RGB24, MEDIASUBTYPE_RGB32, MEDIASUBTYPE_RGB555,
    MEDIASUBTYPE_RGB565, MEDIASUBTYPE_RGB8, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_PIXEL_ASPECT_RATIO, MF_VIDEO_FORMAT_NV11,
    MF_VIDEO_FORMAT_NV12, MF_VIDEO_FORMAT_RGB24, MF_VIDEO_FORMAT_RGB32, MF_VIDEO_FORMAT_RGB555,
    MF_VIDEO_FORMAT_RGB565, MF_VIDEO_FORMAT_RGB8, MF_VIDEO_FORMAT_UYVY, MF_VIDEO_FORMAT_YUY2,
    MF_VIDEO_FORMAT_YV12, MF_VIDEO_FORMAT_YVYU,
};
use crate::misc::mfplat::{
    MFCalculateImageSize, MFCreateAttributes, MFCreateMediaType, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::msauddecmft::IID_IMFTransform;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs, IIDs, DMO Error Codes & WMV/VC-1 Subtypes
// ============================================================================

pub const CLSID_WMVDecoderMFT: Guid = guid("82d353df-90bd-4382-8bc2-3f6192b76e34");
pub const IID_IMediaObject: Guid = guid("d8ad0f58-5494-4102-97c5-ec798e59bcf4");

const DMO_E_INVALIDSTREAMINDEX: HRESULT = 0x8004_0201u32 as HRESULT;
const DMO_E_INVALIDTYPE: HRESULT = 0x8004_0202u32 as HRESULT;
const DMO_E_TYPE_NOT_SET: HRESULT = 0x8004_0203u32 as HRESULT;
const DMO_E_NOTACCEPTING: HRESULT = 0x8004_0204u32 as HRESULT;
const DMO_E_NO_MORE_ITEMS: HRESULT = 0x8004_0206u32 as HRESULT;

const DMO_SET_TYPEF_TEST_ONLY: u32 = 0x0000_0001;
const DMO_SET_TYPEF_CLEAR: u32 = 0x0000_0002;
const DMO_INPUT_STATUSF_ACCEPT_DATA: u32 = 0x0000_0001;

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;
const MFT_INPUT_STATUS_ACCEPT_DATA: u32 = 0x0000_0001;
const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

const MF_SA_D3D_AWARE: Guid = guid("eaa35c29-775e-488e-9b61-b3283e49583b");
const MF_SA_D3D11_AWARE: Guid = guid("206b4fc8-fcf9-4c51-afe3-9764369e33a0");

pub const MF_VIDEO_FORMAT_WMV1: Guid = mediatype_guid(make_fourcc(b'W', b'M', b'V', b'1'));
pub const MF_VIDEO_FORMAT_WMV2: Guid = mediatype_guid(make_fourcc(b'W', b'M', b'V', b'2'));
pub const MF_VIDEO_FORMAT_WMV3: Guid = mediatype_guid(make_fourcc(b'W', b'M', b'V', b'3'));
pub const MEDIASUBTYPE_WMVP: Guid = mediatype_guid(make_fourcc(b'W', b'M', b'V', b'P'));
pub const MEDIASUBTYPE_WVP2: Guid = mediatype_guid(make_fourcc(b'W', b'V', b'P', b'2'));
pub const MEDIASUBTYPE_WMVR: Guid = mediatype_guid(make_fourcc(b'W', b'M', b'V', b'R'));
pub const MEDIASUBTYPE_WMVA: Guid = mediatype_guid(make_fourcc(b'W', b'M', b'V', b'A'));
pub const MF_VIDEO_FORMAT_WVC1: Guid = mediatype_guid(make_fourcc(b'W', b'V', b'C', b'1'));
pub const MEDIASUBTYPE_VC1S: Guid = mediatype_guid(make_fourcc(b'V', b'C', b'1', b'S'));

const WMV_INPUT_SUBTYPES: &[Guid] = &[
    MF_VIDEO_FORMAT_WMV1,
    MF_VIDEO_FORMAT_WMV2,
    MF_VIDEO_FORMAT_WMV3,
    MEDIASUBTYPE_WMVP,
    MEDIASUBTYPE_WVP2,
    MEDIASUBTYPE_WMVR,
    MEDIASUBTYPE_WMVA,
    MF_VIDEO_FORMAT_WVC1,
    MEDIASUBTYPE_VC1S,
];

const WMV_MFT_OUTPUT_SUBTYPES: &[Guid] = &[
    MF_VIDEO_FORMAT_YV12,
    MF_VIDEO_FORMAT_YUY2,
    MF_VIDEO_FORMAT_UYVY,
    MF_VIDEO_FORMAT_YVYU,
    MF_VIDEO_FORMAT_NV11,
    MF_VIDEO_FORMAT_NV12,
    MF_VIDEO_FORMAT_RGB32,
    MF_VIDEO_FORMAT_RGB24,
    MF_VIDEO_FORMAT_RGB565,
    MF_VIDEO_FORMAT_RGB555,
    MF_VIDEO_FORMAT_RGB8,
];

const WMV_DMO_OUTPUT_SUBTYPES: &[Guid] = &[
    MF_VIDEO_FORMAT_YV12,
    MF_VIDEO_FORMAT_YUY2,
    MF_VIDEO_FORMAT_UYVY,
    MF_VIDEO_FORMAT_YVYU,
    MF_VIDEO_FORMAT_NV11,
    MF_VIDEO_FORMAT_NV12,
    MEDIASUBTYPE_RGB32,
    MEDIASUBTYPE_RGB24,
    MEDIASUBTYPE_RGB565,
    MEDIASUBTYPE_RGB555,
    MEDIASUBTYPE_RGB8,
];

fn is_supported_wmv_output_subtype(s: &Guid) -> bool {
    WMV_MFT_OUTPUT_SUBTYPES.contains(s) || WMV_DMO_OUTPUT_SUBTYPES.contains(s)
}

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
// WMV Decoder Object (`IMFTransform` at offset 0 + `IMediaObject` at offset 8)
// ============================================================================

#[derive(Clone)]
struct DmoMediaTypeSaved {
    majortype: Guid,
    subtype: Guid,
    fixed_size: u32,
    temporal_compression: u32,
    sample_size: u32,
    formattype: Guid,
}

struct WmvDecoderState {
    input_type: Option<Arc<OwnedCom>>,
    output_type: Option<Arc<OwnedCom>>,
    dmo_in_type: Option<DmoMediaTypeSaved>,
    dmo_out_type: Option<DmoMediaTypeSaved>,
    attributes: Arc<OwnedCom>,
    width: u32,
    height: u32,
    frame_rate: u64,
    pixel_aspect: u64,
    max_latency: i64,
    draining: bool,
    pending_input: VecDeque<Arc<OwnedCom>>,
}

#[repr(C)]
struct WmvDecoderObj {
    vtbl_mft: *const usize, // offset 0: IMFTransform
    vtbl_dmo: *const usize, // offset 8: IMediaObject
    refs: AtomicU32,
    state: Mutex<WmvDecoderState>,
}

const WMV_OFF_DMO: usize = std::mem::offset_of!(WmvDecoderObj, vtbl_dmo);

#[inline]
unsafe fn wmv_from_offset<'a>(this: usize, off: usize) -> Option<&'a WmvDecoderObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const WmvDecoderObj))
    }
}

unsafe extern "win64" fn wmv_qi_common(
    base: usize,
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
    let Some(obj) = wmv_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IMFTransform {
        base
    } else if iid == IID_IMediaObject {
        base + WMV_OFF_DMO
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wmv_add_ref_base(base: usize) -> u32 {
    wmv_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn wmv_release_base(base: usize) -> u32 {
    let Some(obj) = wmv_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut WmvDecoderObj);
        0
    } else {
        prev - 1
    }
}

// --- IMFTransform (26 slots) ---

unsafe extern "win64" fn wmv_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    wmv_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn wmv_add_ref(this: usize) -> u32 {
    wmv_add_ref_base(this)
}
unsafe extern "win64" fn wmv_release(this: usize) -> u32 {
    wmv_release_base(this)
}
unsafe extern "win64" fn wmv_get_stream_limits(
    this: usize,
    p_in_min: *mut u32,
    p_in_max: *mut u32,
    p_out_min: *mut u32,
    p_out_max: *mut u32,
) -> HRESULT {
    if wmv_from_offset(this, 0).is_none() {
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
unsafe extern "win64" fn wmv_get_stream_count(
    this: usize,
    pc_in: *mut u32,
    pc_out: *mut u32,
) -> HRESULT {
    if wmv_from_offset(this, 0).is_none() {
        return E_INVALIDARG;
    }
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pc_in, 1);
    std::ptr::write_unaligned(pc_out, 1);
    S_OK
}
unsafe extern "win64" fn wmv_get_stream_ids(
    _this: usize,
    _in_sz: u32,
    _p_in: *mut u32,
    _out_sz: u32,
    _p_out: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wmv_get_input_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    if wmv_from_offset(this, 0).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    std::ptr::write_bytes(p_info, 0, 24);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0x0000_0001);
    S_OK
}
unsafe extern "win64" fn wmv_get_output_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, 0) else {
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
        .unwrap_or(MF_VIDEO_FORMAT_YV12);
    let mut img_size = w.saturating_mul(h).saturating_mul(3) / 2;
    let _ = MFCalculateImageSize(&subtype, w, h, &mut img_size);
    std::ptr::write_unaligned(p_info as *mut u32, 0x0000_0003);
    std::ptr::write_unaligned(p_info.add(4) as *mut u32, img_size);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0);
    S_OK
}
unsafe extern "win64" fn wmv_get_attributes(this: usize, pp_attrs: *mut *mut c_void) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    let Some(obj) = wmv_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let attrs = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).attributes);
    std::ptr::write_unaligned(pp_attrs, attrs.clone_raw());
    S_OK
}
unsafe extern "win64" fn wmv_get_stream_attrs(
    _this: usize,
    _id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn wmv_delete_input_stream(_this: usize, _id: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wmv_add_input_streams(
    _this: usize,
    _c_streams: u32,
    _p_ids: *const u32,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wmv_get_input_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if wmv_from_offset(this, 0).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(subtype) = WMV_INPUT_SUBTYPES.get(type_index as usize) else {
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
unsafe extern "win64" fn wmv_get_output_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = wmv_from_offset(this, 0) else {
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
    let Some(&subtype) = WMV_MFT_OUTPUT_SUBTYPES.get(type_index as usize) else {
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
    attr_set_u32(mt, &MF_MT_INTERLACE_MODE, 2);
    attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    attr_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}
unsafe extern "win64" fn wmv_set_input_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, 0) else {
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
        || !subtype.is_some_and(|s| WMV_INPUT_SUBTYPES.contains(&s))
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let fs = attr_get_u64(p_type, &MF_MT_FRAME_SIZE).unwrap_or((640u64 << 32) | 480);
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
unsafe extern "win64" fn wmv_set_output_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, 0) else {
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
        || !subtype.is_some_and(|s| is_supported_wmv_output_subtype(&s))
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
unsafe extern "win64" fn wmv_get_input_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = wmv_from_offset(this, 0) else {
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
unsafe extern "win64" fn wmv_get_output_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = wmv_from_offset(this, 0) else {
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
unsafe extern "win64" fn wmv_get_input_status(
    this: usize,
    stream_id: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, 0) else {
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
unsafe extern "win64" fn wmv_get_output_status(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    if wmv_from_offset(this, 0).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_flags, 0);
    S_OK
}
unsafe extern "win64" fn wmv_set_output_bounds(_this: usize, _l: i64, _u: i64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wmv_process_event(
    _this: usize,
    _id: u32,
    _ev: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wmv_process_message(this: usize, msg: u32, _param: usize) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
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
unsafe extern "win64" fn wmv_process_input(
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
    let Some(obj) = wmv_from_offset(this, 0) else {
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
unsafe extern "win64" fn wmv_process_output(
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
    let Some(obj) = wmv_from_offset(this, 0) else {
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

fn wmv_mft_vtable() -> &'static [usize; 26] {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wmv_qi as *const () as usize,
            wmv_add_ref as *const () as usize,
            wmv_release as *const () as usize,
            wmv_get_stream_limits as *const () as usize,
            wmv_get_stream_count as *const () as usize,
            wmv_get_stream_ids as *const () as usize,
            wmv_get_input_stream_info as *const () as usize,
            wmv_get_output_stream_info as *const () as usize,
            wmv_get_attributes as *const () as usize,
            wmv_get_stream_attrs as *const () as usize,
            wmv_get_stream_attrs as *const () as usize,
            wmv_delete_input_stream as *const () as usize,
            wmv_add_input_streams as *const () as usize,
            wmv_get_input_available_type as *const () as usize,
            wmv_get_output_available_type as *const () as usize,
            wmv_set_input_type as *const () as usize,
            wmv_set_output_type as *const () as usize,
            wmv_get_input_current_type as *const () as usize,
            wmv_get_output_current_type as *const () as usize,
            wmv_get_input_status as *const () as usize,
            wmv_get_output_status as *const () as usize,
            wmv_set_output_bounds as *const () as usize,
            wmv_process_event as *const () as usize,
            wmv_process_message as *const () as usize,
            wmv_process_input as *const () as usize,
            wmv_process_output as *const () as usize,
        ])
    })
}

// --- IMediaObject (24 slots: mediaobj.idl) ---

/// Win64 `DMO_MEDIA_TYPE` (`mediaobj.idl`, 88 bytes):
/// `majortype`(0), `subtype`(16), `bFixedSizeSamples`(32), `bTemporalCompression`(36),
/// `lSampleSize`(40), `formattype`(44), 4-byte pad(60), `pUnk`(64), `cbFormat`(72), `pbFormat`(80).
#[repr(C)]
struct DmoMediaType {
    majortype: Guid,
    subtype: Guid,
    b_fixed_size_samples: u32,
    b_temporal_compression: u32,
    l_sample_size: u32,
    formattype: Guid,
    p_unk: *mut c_void,
    cb_format: u32,
    pb_format: *mut u8,
}

const _: () = {
    assert!(std::mem::size_of::<DmoMediaType>() == 88);
    assert!(std::mem::offset_of!(DmoMediaType, formattype) == 44);
    assert!(std::mem::offset_of!(DmoMediaType, p_unk) == 64);
    assert!(std::mem::offset_of!(DmoMediaType, cb_format) == 72);
    assert!(std::mem::offset_of!(DmoMediaType, pb_format) == 80);
};

unsafe fn write_dmo_media_type(dst: *mut u8, major: &Guid, subtype: &Guid, saved: Option<&DmoMediaTypeSaved>) {
    let raw = DmoMediaType {
        majortype: *major,
        subtype: *subtype,
        b_fixed_size_samples: saved.map_or(0, |s| s.fixed_size),
        b_temporal_compression: saved.map_or(0, |s| s.temporal_compression),
        l_sample_size: saved.map_or(0, |s| s.sample_size),
        formattype: saved.map_or(Guid::ZERO, |s| s.formattype),
        p_unk: std::ptr::null_mut(),
        cb_format: 0,
        pb_format: std::ptr::null_mut(),
    };
    std::ptr::write_bytes(dst, 0, std::mem::size_of::<DmoMediaType>());
    std::ptr::write_unaligned(dst as *mut DmoMediaType, raw);
}

unsafe fn read_dmo_media_type(src: *const u8) -> DmoMediaTypeSaved {
    let raw = std::ptr::read_unaligned(src as *const DmoMediaType);
    DmoMediaTypeSaved {
        majortype: raw.majortype,
        subtype: raw.subtype,
        fixed_size: raw.b_fixed_size_samples,
        temporal_compression: raw.b_temporal_compression,
        sample_size: raw.l_sample_size,
        formattype: raw.formattype,
    }
}

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WMV_OFF_DMO {
        return E_INVALIDARG;
    }
    wmv_qi_common(this - WMV_OFF_DMO, riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 {
    if this < WMV_OFF_DMO {
        return 0;
    }
    wmv_add_ref_base(this - WMV_OFF_DMO)
}
unsafe extern "win64" fn dmo_release(this: usize) -> u32 {
    if this < WMV_OFF_DMO {
        return 0;
    }
    wmv_release_base(this - WMV_OFF_DMO)
}
unsafe extern "win64" fn dmo_get_stream_count(
    this: usize,
    pc_in: *mut u32,
    pc_out: *mut u32,
) -> HRESULT {
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pc_in, 1);
    std::ptr::write_unaligned(pc_out, 1);
    S_OK
}
unsafe extern "win64" fn dmo_get_input_stream_info(
    this: usize,
    idx: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    std::ptr::write_unaligned(pdw_flags, 0x0000_0001);
    S_OK
}
unsafe extern "win64" fn dmo_get_output_stream_info(
    this: usize,
    idx: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    std::ptr::write_unaligned(pdw_flags, 0x0000_0003);
    S_OK
}
unsafe extern "win64" fn dmo_get_input_type(
    this: usize,
    idx: u32,
    type_idx: u32,
    pmt: *mut u8,
) -> HRESULT {
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let Some(subtype) = WMV_INPUT_SUBTYPES.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if !pmt.is_null() {
        write_dmo_media_type(pmt, &MF_MEDIA_TYPE_VIDEO, subtype, None);
    }
    S_OK
}
unsafe extern "win64" fn dmo_get_output_type(
    this: usize,
    idx: u32,
    type_idx: u32,
    pmt: *mut u8,
) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dmo_in_type
        .is_none()
    {
        return DMO_E_TYPE_NOT_SET;
    }
    let Some(subtype) = WMV_DMO_OUTPUT_SUBTYPES.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if !pmt.is_null() {
        write_dmo_media_type(pmt, &MF_MEDIA_TYPE_VIDEO, subtype, None);
    }
    S_OK
}
unsafe extern "win64" fn dmo_set_input_type(
    this: usize,
    idx: u32,
    pmt: *const u8,
    flags: u32,
) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 || pmt.is_null() {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dmo_in_type = None;
        st.dmo_out_type = None;
        return S_OK;
    }
    let parsed = read_dmo_media_type(pmt);
    if parsed.majortype != MF_MEDIA_TYPE_VIDEO || !WMV_INPUT_SUBTYPES.contains(&parsed.subtype) {
        return DMO_E_INVALIDTYPE;
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dmo_in_type = Some(parsed);
    }
    S_OK
}
unsafe extern "win64" fn dmo_set_output_type(
    this: usize,
    idx: u32,
    pmt: *const u8,
    flags: u32,
) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 || pmt.is_null() {
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dmo_out_type = None;
        return S_OK;
    }
    if obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dmo_in_type
        .is_none()
    {
        return DMO_E_TYPE_NOT_SET;
    }
    let parsed = read_dmo_media_type(pmt);
    if parsed.majortype != MF_MEDIA_TYPE_VIDEO
        || !is_supported_wmv_output_subtype(&parsed.subtype)
    {
        return DMO_E_INVALIDTYPE;
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dmo_out_type = Some(parsed);
    }
    S_OK
}
unsafe extern "win64" fn dmo_get_input_current_type(
    this: usize,
    idx: u32,
    pmt: *mut u8,
) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(saved) = st.dmo_in_type.as_ref() else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_dmo_media_type(pmt, &saved.majortype, &saved.subtype, Some(saved));
    S_OK
}
unsafe extern "win64" fn dmo_get_output_current_type(
    this: usize,
    idx: u32,
    pmt: *mut u8,
) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(saved) = st.dmo_out_type.as_ref() else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_dmo_media_type(pmt, &saved.majortype, &saved.subtype, Some(saved));
    S_OK
}
unsafe extern "win64" fn dmo_get_input_size_info(
    this: usize,
    idx: u32,
    pcb_size: *mut u32,
    pcb_lookahead: *mut u32,
    pcb_align: *mut u32,
) -> HRESULT {
    if pcb_size.is_null() || pcb_lookahead.is_null() || pcb_align.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dmo_in_type
        .is_none()
    {
        return DMO_E_TYPE_NOT_SET;
    }
    std::ptr::write_unaligned(pcb_size, 1);
    std::ptr::write_unaligned(pcb_lookahead, 0);
    std::ptr::write_unaligned(pcb_align, 1);
    S_OK
}
unsafe extern "win64" fn dmo_get_output_size_info(
    this: usize,
    idx: u32,
    pcb_size: *mut u32,
    pcb_align: *mut u32,
) -> HRESULT {
    if pcb_size.is_null() || pcb_align.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.dmo_out_type.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    let sz = st.width.saturating_mul(st.height).saturating_mul(3) / 2;
    std::ptr::write_unaligned(pcb_size, sz.max(1));
    std::ptr::write_unaligned(pcb_align, 1);
    S_OK
}
unsafe extern "win64" fn dmo_get_input_max_latency(
    this: usize,
    idx: u32,
    prt: *mut i64,
) -> HRESULT {
    if prt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let lat = obj.state.lock().unwrap_or_else(|e| e.into_inner()).max_latency;
    std::ptr::write_unaligned(prt, lat);
    S_OK
}
unsafe extern "win64" fn dmo_set_input_max_latency(
    this: usize,
    idx: u32,
    rt: i64,
) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).max_latency = rt;
    S_OK
}
unsafe extern "win64" fn dmo_flush(this: usize) -> HRESULT {
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    let dropped: Vec<Arc<OwnedCom>> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.draining = false;
        st.pending_input.drain(..).collect()
    };
    drop(dropped);
    S_OK
}
unsafe extern "win64" fn dmo_discontinuity(this: usize, idx: u32) -> HRESULT {
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    S_OK
}
unsafe extern "win64" fn dmo_allocate_resources(this: usize) -> HRESULT {
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn dmo_free_resources(this: usize) -> HRESULT {
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn dmo_get_input_status(
    this: usize,
    idx: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let f = if st.dmo_in_type.is_some() && st.dmo_out_type.is_some() && !st.draining {
        DMO_INPUT_STATUSF_ACCEPT_DATA
    } else {
        0
    };
    std::ptr::write_unaligned(pdw_flags, f);
    S_OK
}
unsafe extern "win64" fn dmo_process_input(
    this: usize,
    idx: u32,
    p_buffer: *mut c_void,
    _flags: u32,
    _rt_ts: i64,
    _rt_len: i64,
) -> HRESULT {
    if p_buffer.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.dmo_in_type.is_none() || st.dmo_out_type.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    if st.draining {
        return DMO_E_NOTACCEPTING;
    }
    S_OK
}
unsafe extern "win64" fn dmo_process_output(
    this: usize,
    _flags: u32,
    c_out: u32,
    p_out_bufs: *mut u8,
    pdw_status: *mut u32,
) -> HRESULT {
    if pdw_status.is_null() || (c_out > 0 && p_out_bufs.is_null()) {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status, 0);
    let Some(obj) = wmv_from_offset(this, WMV_OFF_DMO) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.dmo_in_type.is_none() || st.dmo_out_type.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    // DMO ProcessOutput returns S_FALSE when no output buffers were produced.
    S_FALSE
}
unsafe extern "win64" fn dmo_lock(this: usize, _b_lock: i32) -> HRESULT {
    if wmv_from_offset(this, WMV_OFF_DMO).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

fn wmv_dmo_vtable() -> &'static [usize; 24] {
    static VTBL: OnceLock<[usize; 24]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            dmo_qi as *const () as usize,
            dmo_add_ref as *const () as usize,
            dmo_release as *const () as usize,
            dmo_get_stream_count as *const () as usize,
            dmo_get_input_stream_info as *const () as usize,
            dmo_get_output_stream_info as *const () as usize,
            dmo_get_input_type as *const () as usize,
            dmo_get_output_type as *const () as usize,
            dmo_set_input_type as *const () as usize,
            dmo_set_output_type as *const () as usize,
            dmo_get_input_current_type as *const () as usize,
            dmo_get_output_current_type as *const () as usize,
            dmo_get_input_size_info as *const () as usize,
            dmo_get_output_size_info as *const () as usize,
            dmo_get_input_max_latency as *const () as usize,
            dmo_set_input_max_latency as *const () as usize,
            dmo_flush as *const () as usize,
            dmo_discontinuity as *const () as usize,
            dmo_allocate_resources as *const () as usize,
            dmo_free_resources as *const () as usize,
            dmo_get_input_status as *const () as usize,
            dmo_process_input as *const () as usize,
            dmo_process_output as *const () as usize,
            dmo_lock as *const () as usize,
        ])
    })
}

unsafe fn create_wmv_decoder(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let mut attrs: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs, 4);
    if hr < 0 || attrs.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_u32(attrs, &MF_SA_D3D_AWARE, 1);
    attr_set_u32(attrs, &MF_SA_D3D11_AWARE, 1);
    let Some(attrs_owned) = OwnedCom::from_raw(attrs) else {
        return E_OUTOFMEMORY;
    };
    let obj = Box::new(WmvDecoderObj {
        vtbl_mft: wmv_mft_vtable().as_ptr(),
        vtbl_dmo: wmv_dmo_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(WmvDecoderState {
            input_type: None,
            output_type: None,
            dmo_in_type: None,
            dmo_out_type: None,
            attributes: attrs_owned,
            width: 640,
            height: 480,
            frame_rate: (30u64 << 32) | 1,
            pixel_aspect: (1u64 << 32) | 1,
            max_latency: 0,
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
// IClassFactory
// ============================================================================

#[repr(C)]
struct WmvFactoryObj {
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
        (*(this as *const WmvFactoryObj)).refs.fetch_add(1, Ordering::AcqRel);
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
        (*(this as *const WmvFactoryObj)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    let prev = (*(this as *const WmvFactoryObj)).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut WmvFactoryObj);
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
    create_wmv_decoder(riid, ppv)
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

fn wmv_cf_vtable() -> &'static [usize; 5] {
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

// ============================================================================
// Exported Functions (`wmvdecod.dll`)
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
    if clsid != CLSID_WMVDecoderMFT {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = Box::new(WmvFactoryObj {
        vtbl: wmv_cf_vtable().as_ptr(),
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

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmv_decoder_supports_both_mft_and_dmo_interfaces() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_WMVDecoderMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );

            // Create as IMFTransform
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
            assert!(!mft.is_null());

            // Configure WMV3 input and NV12 output on IMFTransform
            let mut in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 13, 0, 2, (&mut in_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(attr_get_guid(in_mt, &MF_MT_SUBTYPE), Some(MF_VIDEO_FORMAT_WMV3));
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);

            let mut out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 5, (&mut out_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(attr_get_guid(out_mt, &MF_MT_SUBTYPE), Some(MF_VIDEO_FORMAT_NV12));
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);

            // QI secondary IMediaObject DMO interface and verify type negotiation
            let mut dmo: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IMediaObject, &mut dmo), S_OK);
            assert!(!dmo.is_null());

            let mut in_c = 0u32;
            let mut out_c = 0u32;
            assert_eq!(
                com_call_slot(
                    dmo,
                    3,
                    (&mut in_c as *mut u32) as u64,
                    (&mut out_c as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((in_c, out_c), (1, 1));

            let mut dmo_in = [0u8; 88];
            assert_eq!(
                com_call_slot(dmo, 6, 0, 7, dmo_in.as_mut_ptr() as u64), // WVC1
                S_OK
            );
            assert_eq!(
                com_call_slot(dmo, 8, 0, dmo_in.as_ptr() as u64, 0), // SetInputType
                S_OK
            );

            let mut dmo_out = [0u8; 88];
            assert_eq!(
                com_call_slot(dmo, 7, 0, 0, dmo_out.as_mut_ptr() as u64), // YV12
                S_OK
            );
            assert_eq!(
                com_call_slot(dmo, 9, 0, dmo_out.as_ptr() as u64, 0), // SetOutputType
                S_OK
            );

            let mut in_flags = 0u32;
            assert_eq!(
                com_call_slot(dmo, 20, 0, (&mut in_flags as *mut u32) as u64, 0),
                S_OK
            );
            assert_eq!(in_flags, DMO_INPUT_STATUSF_ACCEPT_DATA);

            com_call_release(dmo);
            com_call_release(out_mt);
            com_call_release(in_mt);
            com_call_release(mft);
            com_call_release(cf);
        }
    }

    #[test]
    fn wmv_decoder_advertises_real_rgb_guids_and_preserves_dmo_formattype_offset_44() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_WMVDecoderMFT, &IID_IClassFactory, &mut cf),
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

            // Set WMV3 input on MFT and check RGB32 output type (index 6) is real MF_VIDEO_FORMAT_RGB32
            let mut in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 13, 0, 2, (&mut in_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);
            let mut out_rgb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 6, (&mut out_rgb as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(attr_get_guid(out_rgb, &MF_MT_SUBTYPE), Some(MF_VIDEO_FORMAT_RGB32));

            // Check IMediaObject DMO: formattype at offset 44 round-trips cleanly & output index 6 is MEDIASUBTYPE_RGB32
            let mut dmo: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IMediaObject, &mut dmo), S_OK);

            let format_videoinfo2 = guid("f72a76a0-eb0a-11d0-ace4-0000c0cc16ba");
            let dmo_in = DmoMediaType {
                majortype: MF_MEDIA_TYPE_VIDEO,
                subtype: MF_VIDEO_FORMAT_WMV3,
                b_fixed_size_samples: 0,
                b_temporal_compression: 1,
                l_sample_size: 4096,
                formattype: format_videoinfo2,
                p_unk: std::ptr::null_mut(),
                cb_format: 0,
                pb_format: std::ptr::null_mut(),
            };
            assert_eq!(
                com_call_slot(dmo, 8, 0, (&dmo_in as *const DmoMediaType) as u64, 0),
                S_OK
            );

            let mut dmo_cur = std::mem::zeroed::<DmoMediaType>();
            assert_eq!(
                com_call_slot(dmo, 10, 0, (&mut dmo_cur as *mut DmoMediaType) as u64, 0),
                S_OK
            );
            assert_eq!(dmo_cur.formattype, format_videoinfo2);
            assert_eq!(dmo_cur.l_sample_size, 4096);

            let mut dmo_out = std::mem::zeroed::<DmoMediaType>();
            assert_eq!(
                com_call_slot(dmo, 7, 0, 6, (&mut dmo_out as *mut DmoMediaType) as u64),
                S_OK
            );
            assert_eq!(dmo_out.subtype, MEDIASUBTYPE_RGB32);

            com_call_release(dmo);
            com_call_release(out_rgb);
            com_call_release(in_mt);
            com_call_release(mft);
            com_call_release(cf);
        }
    }
}
