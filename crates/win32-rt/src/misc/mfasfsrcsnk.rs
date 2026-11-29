// Ported from Wine 11.23 dlls/mfasfsrcsnk/ (LGPL-2.1-or-later)
//! `mfasfsrcsnk.dll`: Media Foundation ASF Byte Stream Handler, Media Sink, ContentInfo,
//! Profile, StreamConfig, Splitter, Multiplexer, and Indexer COM implementations.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mf::{
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFMediaSource, IID_IMFStreamSink,
    MEDIASINK_RATELESS, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mferror::{
    MF_E_ASF_MISSINGDATA, MF_E_ASF_NOINDEX, MF_E_ASF_OUTOFRANGE, MF_E_BUFFERTOOSMALL,
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_FOUND, MF_E_NOT_INITIALIZED,
    MF_E_NO_CLOCK, MF_E_NO_MORE_TYPES, MF_E_SHUTDOWN, MF_E_STREAMSINK_EXISTS,
    MF_E_STREAMSINK_REMOVED, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
};
use crate::misc::mfplat::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use crate::misc::mfplat::format_helpers::{MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO};
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFMediaTypeHandler, MFCreateAsyncResult, MFCreateEventQueue,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample,
    MFCreateStreamDescriptor, MFInitMediaTypeFromWaveFormatEx, MFPutWorkItemEx,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MF_MT_MAJOR_TYPE,
};
use crate::misc::wmasf::{
    build_asf_header_bytes, parse_asf_header, parse_asf_header_size, AsfHeaderInfo,
    ASF_AUDIO_MEDIA, ASF_DATA_OBJECT, ASF_MIN_HEADER_SIZE, ASF_VIDEO_MEDIA,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HRESULT, S_FALSE, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs & IIDs (mfasfsrcsnk.idl / wmcontainer.idl / mfidl.idl)
// ============================================================================

pub const CLSID_AsfByteStreamPlugin: Guid = guid("41457294-644c-4298-a28a-bd69f2c0cf3b");

pub const IID_IMFByteStreamHandler: Guid = guid("bb420aa4-765b-4a1f-91fe-d6a8a143924c");
pub const IID_IMFFinalizableMediaSink: Guid = guid("eaecb74a-9a50-42ce-9541-6a7f57aa4ad7");
pub const IID_IMFASFContentInfo: Guid = guid("b1dca5cd-d5da-4451-8e9e-db5c59914ead");
pub const IID_IMFASFProfile: Guid = guid("d267bf6a-028b-4e0d-903d-43f0ef82d0d4");
pub const IID_IMFASFStreamConfig: Guid = guid("9e8ae8d2-dbbd-4200-9aca-06e6df484913");
pub const IID_IMFASFSplitter: Guid = guid("12558295-e399-11d5-bc2a-00b0d0f3f4ab");
pub const IID_IMFASFMultiplexer: Guid = guid("57bdd80a-9b38-4838-b737-c58f670d7d4f");
pub const IID_IMFASFIndexer: Guid = guid("53590f48-dc3b-4297-813f-787761ad7b3e");

const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
const ASF_STATUSFLAGS_INCOMPLETE: u32 = 0x1;
const MFASFSPLITTER_PACKET_BOUNDARY: u32 = 0x01;
const MFASFMULTIPLEXER_AUTOADJUST_BITRATE: u32 = 0x0000_0001;
const GUID_NULL: Guid = Guid::ZERO;

// ============================================================================
// Lock-Safe Owned COM Pointer Wrapper
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    /// Wrap an already-AddRef'd pointer (transfers ownership without adding a ref).
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    /// AddRef and wrap a borrowed pointer (must be called OUTSIDE any Mutex).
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

    /// Produce a new AddRef'd raw pointer for an out-parameter (call OUTSIDE any Mutex).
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

unsafe fn media_type_get_guid(mt: *mut c_void, key: &Guid) -> Option<Guid> {
    if mt.is_null() {
        return None;
    }
    let mut out = Guid::ZERO;
    // IMFAttributes::GetGUID is slot 10
    let hr = com_call_slot(
        mt,
        10,
        key as *const Guid as u64,
        (&mut out as *mut Guid) as u64,
        0,
    );
    if hr >= 0 {
        Some(out)
    } else {
        None
    }
}

unsafe fn media_type_set_guid(mt: *mut c_void, key: &Guid, val: &Guid) -> HRESULT {
    if mt.is_null() {
        return E_INVALIDARG;
    }
    // IMFAttributes::SetGUID is slot 24
    com_call_slot(
        mt,
        24,
        key as *const Guid as u64,
        val as *const Guid as u64,
        0,
    )
}

unsafe fn media_type_clone(src: *mut c_void) -> Result<Arc<OwnedCom>, HRESULT> {
    let mut dst: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut dst);
    if hr < 0 || dst.is_null() {
        return Err(if hr < 0 { hr } else { E_OUTOFMEMORY });
    }
    // IMFAttributes::CopyAllItems is slot 32
    let chr = com_call_slot(src, 32, dst as u64, 0, 0);
    if chr < 0 {
        com_call_release(dst);
        return Err(chr);
    }
    OwnedCom::from_raw(dst).ok_or(E_OUTOFMEMORY)
}

unsafe fn read_buffer_bytes(buf: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if buf.is_null() {
        return Err(E_POINTER);
    }
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let hr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    let mut out = vec![0u8; cur_len as usize];
    if cur_len > 0 && !data_ptr.is_null() {
        std::ptr::copy_nonoverlapping(data_ptr, out.as_mut_ptr(), cur_len as usize);
    }
    let _ = com_call_slot(buf, 4, 0, 0, 0);
    Ok(out)
}

unsafe fn write_buffer_bytes(buf: *mut c_void, src: &[u8]) -> HRESULT {
    if buf.is_null() {
        return E_POINTER;
    }
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let hr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if hr < 0 {
        return hr;
    }
    if (max_len as usize) < src.len() {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        return MF_E_BUFFERTOOSMALL;
    }
    if !src.is_empty() && !data_ptr.is_null() {
        std::ptr::copy_nonoverlapping(src.as_ptr(), data_ptr, src.len());
    }
    let _ = com_call_slot(buf, 4, 0, 0, 0);
    // IMFMediaBuffer::SetCurrentLength is slot 6
    com_call_slot(buf, 6, src.len() as u64, 0, 0)
}

unsafe fn read_sample_bytes(sample: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if sample.is_null() {
        return Err(E_POINTER);
    }
    let mut buf: *mut c_void = std::ptr::null_mut();
    // IMFSample::ConvertToContiguousBuffer is slot 41
    let hr = com_call_slot(sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let bytes = read_buffer_bytes(buf);
    com_call_release(buf);
    bytes
}

// ============================================================================
// IMFASFStreamConfig (inherits IMFAttributes: 33 + 10 = 43 slots)
// ============================================================================

#[derive(Clone)]
struct AsfStreamConfigState {
    stream_type: Guid,
    stream_number: u16,
    media_type: Option<Arc<OwnedCom>>,
    payload_extensions: Vec<(Guid, u16, Vec<u8>)>,
}

#[repr(C)]
struct AsfStreamConfigObj {
    hdr: AttrHeader,
    state: Mutex<AsfStreamConfigState>,
}

#[inline]
unsafe fn sc_ref<'a>(this: usize) -> Option<&'a AsfStreamConfigObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfStreamConfigObj))
    }
}

unsafe extern "win64" fn sc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFASFStreamConfig))
}

unsafe extern "win64" fn sc_get_stream_type(this: usize, p_guid: *mut Guid) -> HRESULT {
    if p_guid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(p_guid, st.stream_type);
    S_OK
}

unsafe extern "win64" fn sc_get_stream_number(this: usize) -> u16 {
    let Some(obj) = sc_ref(this) else {
        return 0;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_number
}

unsafe extern "win64" fn sc_set_stream_number(this: usize, w_stream_num: u16) -> HRESULT {
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    if w_stream_num == 0 || w_stream_num > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_number = w_stream_num;
    S_OK
}

unsafe extern "win64" fn sc_get_media_type(this: usize, pp_mt: *mut *mut c_void) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .media_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_NOT_FOUND;
    };
    let raw = mt.clone_raw();
    std::ptr::write_unaligned(pp_mt, raw);
    S_OK
}

unsafe extern "win64" fn sc_set_media_type(this: usize, p_mt: *mut c_void) -> HRESULT {
    if p_mt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let major = media_type_get_guid(p_mt, &MF_MT_MAJOR_TYPE);
    let cloned = match media_type_clone(p_mt) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = major {
            st.stream_type = m;
        }
        st.media_type.replace(cloned)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sc_get_payload_ext_count(this: usize, pc_ext: *mut u16) -> HRESULT {
    if pc_ext.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let n = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .payload_extensions
        .len()
        .min(u16::MAX as usize) as u16;
    std::ptr::write_unaligned(pc_ext, n);
    S_OK
}

unsafe extern "win64" fn sc_get_payload_ext(
    this: usize,
    w_ext_index: u16,
    p_guid_ext_type: *mut Guid,
    pcb_ext_data_size: *mut u16,
    pb_ext_sys_info: *mut u8,
    pcb_ext_sys_info: *mut u32,
) -> HRESULT {
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((ext_guid, ext_size, sys_info)) = st.payload_extensions.get(w_ext_index as usize)
    else {
        return MF_E_INVALIDINDEX;
    };
    if !p_guid_ext_type.is_null() {
        write_guid(p_guid_ext_type, *ext_guid);
    }
    if !pcb_ext_data_size.is_null() {
        std::ptr::write_unaligned(pcb_ext_data_size, *ext_size);
    }
    if !pcb_ext_sys_info.is_null() {
        let cap = std::ptr::read_unaligned(pcb_ext_sys_info) as usize;
        std::ptr::write_unaligned(pcb_ext_sys_info, sys_info.len() as u32);
        if !pb_ext_sys_info.is_null() {
            if cap < sys_info.len() {
                return MF_E_BUFFERTOOSMALL;
            }
            if !sys_info.is_empty() {
                std::ptr::copy_nonoverlapping(sys_info.as_ptr(), pb_ext_sys_info, sys_info.len());
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn sc_add_payload_ext(
    this: usize,
    guid_ext_type: *const Guid,
    cb_ext_data_size: u16,
    pb_ext_sys_info: *const u8,
    cb_ext_sys_info: u32,
) -> HRESULT {
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(ext_guid) = read_guid(guid_ext_type) else {
        return E_POINTER;
    };
    let mut info = Vec::new();
    if cb_ext_sys_info > 0 {
        if pb_ext_sys_info.is_null() {
            return E_POINTER;
        }
        info.resize(cb_ext_sys_info as usize, 0);
        std::ptr::copy_nonoverlapping(pb_ext_sys_info, info.as_mut_ptr(), cb_ext_sys_info as usize);
    }
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .payload_extensions
        .push((ext_guid, cb_ext_data_size, info));
    S_OK
}

unsafe extern "win64" fn sc_remove_all_payload_ext(this: usize) -> HRESULT {
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .payload_extensions
        .clear();
    S_OK
}

unsafe extern "win64" fn sc_clone(this: usize, pp_stream: *mut *mut c_void) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = sc_ref(this) else {
        return E_INVALIDARG;
    };
    let (stream_type, stream_number, mt_opt, exts) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.stream_type,
            st.stream_number,
            st.media_type.clone(),
            st.payload_extensions.clone(),
        )
    };
    let cloned_mt = match mt_opt {
        Some(mt) => match media_type_clone(mt.as_ptr()) {
            Ok(c) => Some(c),
            Err(hr) => return hr,
        },
        None => None,
    };
    let new_obj = Box::new(AsfStreamConfigObj {
        hdr: AttrHeader {
            vtbl: asf_stream_config_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        state: Mutex::new(AsfStreamConfigState {
            stream_type,
            stream_number,
            media_type: cloned_mt,
            payload_extensions: exts,
        }),
    });
    let new_ptr = Box::into_raw(new_obj) as *mut c_void;
    // Copy IMFAttributes items via CopyAllItems (slot 32).
    let _ = com_call_slot(this as *mut c_void, 32, new_ptr as u64, 0, 0);
    std::ptr::write_unaligned(pp_stream, new_ptr);
    S_OK
}

fn asf_stream_config_vtable() -> &'static [usize; 43] {
    static VTBL: OnceLock<[usize; 43]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<AsfStreamConfigObj>(sc_qi as *const () as usize);
        let mut full = [0usize; 43];
        full[..33].copy_from_slice(&base);
        full[33] = sc_get_stream_type as *const () as usize;
        full[34] = sc_get_stream_number as *const () as usize;
        full[35] = sc_set_stream_number as *const () as usize;
        full[36] = sc_get_media_type as *const () as usize;
        full[37] = sc_set_media_type as *const () as usize;
        full[38] = sc_get_payload_ext_count as *const () as usize;
        full[39] = sc_get_payload_ext as *const () as usize;
        full[40] = sc_add_payload_ext as *const () as usize;
        full[41] = sc_remove_all_payload_ext as *const () as usize;
        full[42] = sc_clone as *const () as usize;
        register_vtable(full)
    })
}

unsafe fn alloc_asf_stream_config(mt: *mut c_void, stream_num: u16) -> Result<*mut c_void, HRESULT> {
    let stream_type = media_type_get_guid(mt, &MF_MT_MAJOR_TYPE).unwrap_or(MF_MEDIA_TYPE_AUDIO);
    let cloned_mt = media_type_clone(mt)?;
    let obj = Box::new(AsfStreamConfigObj {
        hdr: AttrHeader {
            vtbl: asf_stream_config_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        state: Mutex::new(AsfStreamConfigState {
            stream_type,
            stream_number: stream_num,
            media_type: Some(cloned_mt),
            payload_extensions: Vec::new(),
        }),
    });
    Ok(Box::into_raw(obj) as *mut c_void)
}

// ============================================================================
// IMFASFProfile (inherits IMFAttributes: 33 + 16 = 49 slots)
// ============================================================================

#[derive(Default)]
struct AsfProfileState {
    streams: Vec<(u16, Arc<OwnedCom>)>,
    mutex_objects: Vec<Arc<OwnedCom>>,
    prioritization: Option<Arc<OwnedCom>>,
}

#[repr(C)]
struct AsfProfileObj {
    hdr: AttrHeader,
    state: Mutex<AsfProfileState>,
}

#[inline]
unsafe fn profile_ref<'a>(this: usize) -> Option<&'a AsfProfileObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfProfileObj))
    }
}

unsafe extern "win64" fn prof_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFASFProfile))
}

unsafe extern "win64" fn prof_get_stream_count(this: usize, pc_streams: *mut u32) -> HRESULT {
    if pc_streams.is_null() {
        return E_POINTER;
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let n = obj.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len() as u32;
    std::ptr::write_unaligned(pc_streams, n);
    S_OK
}

unsafe extern "win64" fn prof_get_stream(
    this: usize,
    dw_stream_index: u32,
    pw_stream_number: *mut u16,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if !pp_stream.is_null() {
        write_null_out(pp_stream);
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .get(dw_stream_index as usize)
            .map(|(num, sc)| (*num, Arc::clone(sc)))
    };
    let Some((num, sc)) = found else {
        return MF_E_INVALIDINDEX;
    };
    if !pw_stream_number.is_null() {
        std::ptr::write_unaligned(pw_stream_number, num);
    }
    if !pp_stream.is_null() {
        std::ptr::write_unaligned(pp_stream, sc.clone_raw());
    }
    S_OK
}

unsafe extern "win64" fn prof_get_stream_by_number(
    this: usize,
    w_stream_number: u16,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .iter()
            .find(|(num, _)| *num == w_stream_number)
            .map(|(_, sc)| Arc::clone(sc))
    };
    let Some(sc) = found else {
        return MF_E_INVALIDSTREAMNUMBER;
    };
    std::ptr::write_unaligned(pp_stream, sc.clone_raw());
    S_OK
}

unsafe extern "win64" fn prof_set_stream(this: usize, p_stream: *mut c_void) -> HRESULT {
    if p_stream.is_null() {
        return E_POINTER;
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    // IMFASFStreamConfig::GetStreamNumber is slot 34, returning u16.
    let snum = com_call_slot_raw(p_stream, 34, &[])
        .map(|v| (v & 0xFFFF) as u16)
        .unwrap_or(0);
    if snum == 0 || snum > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(retained) = OwnedCom::retain(p_stream) else {
        return E_POINTER;
    };
    let replaced = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, existing)) = st.streams.iter_mut().find(|(n, _)| *n == snum) {
            Some(std::mem::replace(existing, retained))
        } else {
            st.streams.push((snum, retained));
            None
        }
    };
    drop(replaced);
    S_OK
}

unsafe extern "win64" fn prof_remove_stream(this: usize, w_stream_number: u16) -> HRESULT {
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .iter()
            .position(|(n, _)| *n == w_stream_number)
            .map(|idx| st.streams.remove(idx).1)
    };
    let Some(old) = removed else {
        return MF_E_INVALIDSTREAMNUMBER;
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn prof_create_stream(
    this: usize,
    p_mt: *mut c_void,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    if p_mt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let next_num = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (1u16..=127)
            .find(|cand| !st.streams.iter().any(|(n, _)| n == cand))
            .unwrap_or(1)
    };
    match alloc_asf_stream_config(p_mt, next_num) {
        Ok(ptr) => {
            std::ptr::write_unaligned(pp_stream, ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn prof_get_mutex_count(this: usize, pc_mutex: *mut u32) -> HRESULT {
    if pc_mutex.is_null() {
        return E_POINTER;
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let n = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mutex_objects
        .len() as u32;
    std::ptr::write_unaligned(pc_mutex, n);
    S_OK
}

unsafe extern "win64" fn prof_get_mutex(
    this: usize,
    dw_mutex_index: u32,
    pp_mutex: *mut *mut c_void,
) -> HRESULT {
    if pp_mutex.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mutex);
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.mutex_objects.get(dw_mutex_index as usize).cloned()
    };
    let Some(m) = found else {
        return MF_E_INVALIDINDEX;
    };
    std::ptr::write_unaligned(pp_mutex, m.clone_raw());
    S_OK
}

unsafe extern "win64" fn prof_add_mutex(this: usize, p_mutex: *mut c_void) -> HRESULT {
    if p_mutex.is_null() {
        return E_POINTER;
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(m) = OwnedCom::retain(p_mutex) else {
        return E_POINTER;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mutex_objects
        .push(m);
    S_OK
}

unsafe extern "win64" fn prof_remove_mutex(this: usize, dw_mutex_index: u32) -> HRESULT {
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (dw_mutex_index as usize) < st.mutex_objects.len() {
            Some(st.mutex_objects.remove(dw_mutex_index as usize))
        } else {
            None
        }
    };
    let Some(old) = removed else {
        return MF_E_INVALIDINDEX;
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn prof_create_mutex(
    _this: usize,
    pp_mutex: *mut *mut c_void,
) -> HRESULT {
    if !pp_mutex.is_null() {
        write_null_out(pp_mutex);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn prof_get_stream_prio(
    this: usize,
    pp_prio: *mut *mut c_void,
) -> HRESULT {
    if pp_prio.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_prio);
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let found = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prioritization
        .clone();
    let Some(p) = found else {
        return MF_E_NOT_FOUND;
    };
    std::ptr::write_unaligned(pp_prio, p.clone_raw());
    S_OK
}

unsafe extern "win64" fn prof_add_stream_prio(this: usize, p_prio: *mut c_void) -> HRESULT {
    if p_prio.is_null() {
        return E_POINTER;
    }
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(p) = OwnedCom::retain(p_prio) else {
        return E_POINTER;
    };
    let old = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prioritization
        .replace(p);
    drop(old);
    S_OK
}

unsafe extern "win64" fn prof_remove_stream_prio(this: usize) -> HRESULT {
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let old = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prioritization
        .take();
    drop(old);
    S_OK
}

unsafe extern "win64" fn prof_create_stream_prio(
    _this: usize,
    pp_prio: *mut *mut c_void,
) -> HRESULT {
    if !pp_prio.is_null() {
        write_null_out(pp_prio);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn prof_clone(this: usize, pp_profile: *mut *mut c_void) -> HRESULT {
    if pp_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile);
    let Some(obj) = profile_ref(this) else {
        return E_INVALIDARG;
    };
    let streams_snap: Vec<(u16, Arc<OwnedCom>)> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams.iter().map(|(n, s)| (*n, Arc::clone(s))).collect()
    };
    let mut new_streams = Vec::with_capacity(streams_snap.len());
    for (num, sc) in streams_snap {
        let mut cloned_ptr: *mut c_void = std::ptr::null_mut();
        // IMFASFStreamConfig::Clone is slot 42
        let hr = com_call_slot(
            sc.as_ptr(),
            42,
            (&mut cloned_ptr as *mut *mut c_void) as u64,
            0,
            0,
        );
        if hr >= 0 && !cloned_ptr.is_null() {
            if let Some(owned) = OwnedCom::from_raw(cloned_ptr) {
                new_streams.push((num, owned));
            }
        }
    }
    let new_obj = Box::new(AsfProfileObj {
        hdr: AttrHeader {
            vtbl: asf_profile_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        state: Mutex::new(AsfProfileState {
            streams: new_streams,
            mutex_objects: Vec::new(),
            prioritization: None,
        }),
    });
    let new_ptr = Box::into_raw(new_obj) as *mut c_void;
    let _ = com_call_slot(this as *mut c_void, 32, new_ptr as u64, 0, 0);
    std::ptr::write_unaligned(pp_profile, new_ptr);
    S_OK
}

fn asf_profile_vtable() -> &'static [usize; 49] {
    static VTBL: OnceLock<[usize; 49]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<AsfProfileObj>(prof_qi as *const () as usize);
        let mut full = [0usize; 49];
        full[..33].copy_from_slice(&base);
        full[33] = prof_get_stream_count as *const () as usize;
        full[34] = prof_get_stream as *const () as usize;
        full[35] = prof_get_stream_by_number as *const () as usize;
        full[36] = prof_set_stream as *const () as usize;
        full[37] = prof_remove_stream as *const () as usize;
        full[38] = prof_create_stream as *const () as usize;
        full[39] = prof_get_mutex_count as *const () as usize;
        full[40] = prof_get_mutex as *const () as usize;
        full[41] = prof_add_mutex as *const () as usize;
        full[42] = prof_remove_mutex as *const () as usize;
        full[43] = prof_create_mutex as *const () as usize;
        full[44] = prof_get_stream_prio as *const () as usize;
        full[45] = prof_add_stream_prio as *const () as usize;
        full[46] = prof_remove_stream_prio as *const () as usize;
        full[47] = prof_create_stream_prio as *const () as usize;
        full[48] = prof_clone as *const () as usize;
        register_vtable(full)
    })
}

unsafe fn alloc_asf_profile() -> *mut c_void {
    let obj = Box::new(AsfProfileObj {
        hdr: AttrHeader {
            vtbl: asf_profile_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        state: Mutex::new(AsfProfileState::default()),
    });
    Box::into_raw(obj) as *mut c_void
}

// ============================================================================
// IMFASFContentInfo (10 slots)
// ============================================================================

struct AsfContentInfoState {
    header_info: Option<AsfHeaderInfo>,
    raw_header: Vec<u8>,
    profile: Option<Arc<OwnedCom>>,
    packet_size: u32,
}

#[repr(C)]
struct AsfContentInfoObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsfContentInfoState>,
}

#[inline]
unsafe fn ci_ref<'a>(this: usize) -> Option<&'a AsfContentInfoObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfContentInfoObj))
    }
}

unsafe extern "win64" fn ci_qi(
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
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFASFContentInfo {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ci_add_ref(this: usize) -> u32 {
    let Some(obj) = ci_ref(this) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ci_release(this: usize) -> u32 {
    let Some(obj) = ci_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfContentInfoObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ci_get_header_size(
    this: usize,
    p_i_start_of_content: *mut c_void,
    cb_header_size: *mut u64,
) -> HRESULT {
    if cb_header_size.is_null() {
        return E_POINTER;
    }
    if ci_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_i_start_of_content.is_null() {
        return E_POINTER;
    }
    let bytes = match read_buffer_bytes(p_i_start_of_content) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    match parse_asf_header_size(&bytes) {
        Ok(sz) => {
            std::ptr::write_unaligned(cb_header_size, sz);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn build_profile_from_asf_info(info: &AsfHeaderInfo) -> Option<Arc<OwnedCom>> {
    let prof_ptr = alloc_asf_profile();
    let prof = OwnedCom::from_raw(prof_ptr)?;
    for s in &info.streams {
        let mut mt: *mut c_void = std::ptr::null_mut();
        if MFCreateMediaType(&mut mt) < 0 || mt.is_null() {
            continue;
        }
        if s.stream_type == ASF_AUDIO_MEDIA {
            let _ = media_type_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
            if s.type_specific_data.len() >= 18 {
                let _ = MFInitMediaTypeFromWaveFormatEx(
                    mt,
                    s.type_specific_data.as_ptr(),
                    s.type_specific_data.len() as u32,
                );
            }
        } else if s.stream_type == ASF_VIDEO_MEDIA {
            let _ = media_type_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
        } else {
            let _ = media_type_set_guid(mt, &MF_MT_MAJOR_TYPE, &s.stream_type);
        }
        if let Ok(sc_ptr) = alloc_asf_stream_config(mt, s.stream_number) {
            // IMFASFProfile::SetStream is slot 36
            let _ = com_call_slot(prof.as_ptr(), 36, sc_ptr as u64, 0, 0);
            com_call_release(sc_ptr);
        }
        com_call_release(mt);
    }
    Some(prof)
}

unsafe extern "win64" fn ci_parse_header(
    this: usize,
    p_ibuffer: *mut c_void,
    cb_offset_within_header: u64,
) -> HRESULT {
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    if p_ibuffer.is_null() {
        return E_POINTER;
    }
    let chunk = match read_buffer_bytes(p_ibuffer) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    const MAX_ASF_HEADER_BYTES: usize = 64 * 1024 * 1024;
    let Ok(off) = usize::try_from(cb_offset_within_header) else {
        return E_INVALIDARG;
    };
    let Some(needed) = off.checked_add(chunk.len()) else {
        return E_INVALIDARG;
    };
    if needed > MAX_ASF_HEADER_BYTES {
        return E_INVALIDARG;
    }
    let full_buf = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if off == 0 {
            st.raw_header = chunk;
        } else {
            if st.raw_header.len() < needed {
                st.raw_header.resize(needed, 0);
            }
            st.raw_header[off..needed].copy_from_slice(&chunk);
        }
        st.raw_header.clone()
    };
    let parsed = match parse_asf_header(&full_buf) {
        Ok(info) => info,
        Err(hr) => return hr,
    };
    if (full_buf.len() as u64) < parsed.header_size {
        return MF_E_ASF_MISSINGDATA;
    }
    let new_prof = build_profile_from_asf_info(&parsed);
    let old_prof = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if parsed.max_packet_size > 0 {
            st.packet_size = parsed.max_packet_size;
        }
        st.header_info = Some(parsed);
        std::mem::replace(&mut st.profile, new_prof)
    };
    drop(old_prof);
    S_OK
}

unsafe fn serialize_content_info_header(obj: &AsfContentInfoObj) -> Vec<u8> {
    let (prof_opt, existing_info, pkt_size) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.profile.clone(), st.header_info.clone(), st.packet_size)
    };
    let mut stream_specs: Vec<(u16, Guid, Vec<u8>)> = Vec::new();
    if let Some(prof) = prof_opt {
        let mut count = 0u32;
        if com_call_slot(prof.as_ptr(), 33, (&mut count as *mut u32) as u64, 0, 0) >= 0 {
            for i in 0..count {
                let mut snum = 0u16;
                let mut sc: *mut c_void = std::ptr::null_mut();
                if com_call_slot(
                    prof.as_ptr(),
                    34,
                    i as u64,
                    (&mut snum as *mut u16) as u64,
                    (&mut sc as *mut *mut c_void) as u64,
                ) >= 0
                    && !sc.is_null()
                {
                    let mut stype = ASF_AUDIO_MEDIA;
                    let _ = com_call_slot(sc, 33, (&mut stype as *mut Guid) as u64, 0, 0);
                    let asf_type = if stype == MF_MEDIA_TYPE_AUDIO {
                        ASF_AUDIO_MEDIA
                    } else if stype == MF_MEDIA_TYPE_VIDEO {
                        ASF_VIDEO_MEDIA
                    } else {
                        stype
                    };
                    stream_specs.push((snum, asf_type, Vec::new()));
                    com_call_release(sc);
                }
            }
        }
    }
    let refs: Vec<(u16, Guid, &[u8])> = stream_specs
        .iter()
        .map(|(n, g, d)| (*n, *g, d.as_slice()))
        .collect();
    let file_id = existing_info
        .as_ref()
        .map(|i| i.file_id)
        .unwrap_or(Guid::from_bytes(crate::misc::new_guid()));
    let dur = existing_info.as_ref().map(|i| i.play_duration_100ns).unwrap_or(0);
    let max_br = existing_info.as_ref().map(|i| i.max_bitrate).unwrap_or(128_000);
    build_asf_header_bytes(file_id, dur, pkt_size, pkt_size, max_br, &refs)
}

unsafe extern "win64" fn ci_generate_header(
    this: usize,
    p_ibuffer: *mut c_void,
    pcb_header: *mut u32,
) -> HRESULT {
    if pcb_header.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    let bytes = serialize_content_info_header(obj);
    std::ptr::write_unaligned(pcb_header, bytes.len() as u32);
    if p_ibuffer.is_null() {
        return S_OK;
    }
    write_buffer_bytes(p_ibuffer, &bytes)
}

unsafe extern "win64" fn ci_get_profile(this: usize, pp_profile: *mut *mut c_void) -> HRESULT {
    if pp_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile);
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    let prof = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profile
        .clone();
    let Some(prof) = prof else {
        return MF_E_NOT_INITIALIZED;
    };
    // IMFASFProfile::Clone is slot 48 (Microsoft spec: GetProfile returns a clone).
    let mut cloned: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(
        prof.as_ptr(),
        48,
        (&mut cloned as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr >= 0 && !cloned.is_null() {
        std::ptr::write_unaligned(pp_profile, cloned);
        S_OK
    } else {
        std::ptr::write_unaligned(pp_profile, prof.clone_raw());
        S_OK
    }
}

unsafe extern "win64" fn ci_set_profile(this: usize, p_profile: *mut c_void) -> HRESULT {
    if p_profile.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(retained) = OwnedCom::retain(p_profile) else {
        return E_POINTER;
    };
    let old = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profile
        .replace(retained);
    drop(old);
    S_OK
}

unsafe extern "win64" fn ci_generate_presentation_descriptor(
    this: usize,
    pp_ipd: *mut *mut c_void,
) -> HRESULT {
    if pp_ipd.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_ipd);
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    let prof = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profile
        .clone();
    let Some(prof) = prof else {
        return MF_E_NOT_INITIALIZED;
    };
    let mut count = 0u32;
    let hr = com_call_slot(prof.as_ptr(), 33, (&mut count as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let mut sds: Vec<*mut c_void> = Vec::with_capacity(count as usize);
    for i in 0..count {
        let mut snum = 0u16;
        let mut sc: *mut c_void = std::ptr::null_mut();
        if com_call_slot(
            prof.as_ptr(),
            34,
            i as u64,
            (&mut snum as *mut u16) as u64,
            (&mut sc as *mut *mut c_void) as u64,
        ) >= 0
            && !sc.is_null()
        {
            let mut mt: *mut c_void = std::ptr::null_mut();
            let _ = com_call_slot(sc, 36, (&mut mt as *mut *mut c_void) as u64, 0, 0);
            let mut sd: *mut c_void = std::ptr::null_mut();
            if !mt.is_null() {
                if MFCreateStreamDescriptor(snum as u32, 1, &mt, &mut sd) >= 0 && !sd.is_null() {
                    sds.push(sd);
                }
                com_call_release(mt);
            }
            com_call_release(sc);
        }
    }
    let pd_hr = MFCreatePresentationDescriptor(sds.len() as u32, sds.as_ptr(), pp_ipd);
    for sd in sds {
        com_call_release(sd);
    }
    pd_hr
}

unsafe extern "win64" fn ci_get_encoding_config_prop_store(
    _this: usize,
    _w_stream_num: u16,
    pp_store: *mut *mut c_void,
) -> HRESULT {
    if !pp_store.is_null() {
        write_null_out(pp_store);
    }
    E_NOTIMPL
}

fn asf_content_info_vtable() -> &'static [usize; 10] {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            ci_qi as *const () as usize,
            ci_add_ref as *const () as usize,
            ci_release as *const () as usize,
            ci_get_header_size as *const () as usize,
            ci_parse_header as *const () as usize,
            ci_generate_header as *const () as usize,
            ci_get_profile as *const () as usize,
            ci_set_profile as *const () as usize,
            ci_generate_presentation_descriptor as *const () as usize,
            ci_get_encoding_config_prop_store as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFASFSplitter (12 slots)
// ============================================================================

struct AsfSplitterState {
    initialized: bool,
    flags: u32,
    selected_streams: Vec<u16>,
    packet_size: usize,
    pending_bytes: Vec<u8>,
    ready_samples: VecDeque<(u16, Vec<u8>, i64)>,
    last_send_time_ms: u32,
}

#[repr(C)]
struct AsfSplitterObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsfSplitterState>,
}

#[inline]
unsafe fn spl_ref<'a>(this: usize) -> Option<&'a AsfSplitterObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfSplitterObj))
    }
}

unsafe extern "win64" fn spl_qi(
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
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFASFSplitter {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn spl_add_ref(this: usize) -> u32 {
    spl_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn spl_release(this: usize) -> u32 {
    let Some(obj) = spl_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfSplitterObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn spl_initialize(this: usize, p_content_info: *mut c_void) -> HRESULT {
    if p_content_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    // Query profile to obtain default stream numbers if present.
    let mut prof: *mut c_void = std::ptr::null_mut();
    let mut streams = Vec::new();
    if com_call_slot(
        p_content_info,
        6,
        (&mut prof as *mut *mut c_void) as u64,
        0,
        0,
    ) >= 0
        && !prof.is_null()
    {
        let mut count = 0u32;
        if com_call_slot(prof, 33, (&mut count as *mut u32) as u64, 0, 0) >= 0 {
            for i in 0..count {
                let mut snum = 0u16;
                let mut sc: *mut c_void = std::ptr::null_mut();
                if com_call_slot(
                    prof,
                    34,
                    i as u64,
                    (&mut snum as *mut u16) as u64,
                    (&mut sc as *mut *mut c_void) as u64,
                ) >= 0
                {
                    if snum > 0 {
                        streams.push(snum);
                    }
                    if !sc.is_null() {
                        com_call_release(sc);
                    }
                }
            }
        }
        com_call_release(prof);
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    st.selected_streams = streams;
    st.pending_bytes.clear();
    st.ready_samples.clear();
    S_OK
}

unsafe extern "win64" fn spl_set_flags(this: usize, dw_flags: u32) -> HRESULT {
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags = dw_flags;
    S_OK
}

unsafe extern "win64" fn spl_get_flags(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let flags = obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags;
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn spl_select_streams(
    this: usize,
    pw_stream_numbers: *const u16,
    w_num_streams: u16,
) -> HRESULT {
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    if w_num_streams > 0 && pw_stream_numbers.is_null() {
        return E_POINTER;
    }
    let mut selected = Vec::with_capacity(w_num_streams as usize);
    for i in 0..w_num_streams as usize {
        selected.push(std::ptr::read_unaligned(pw_stream_numbers.add(i)));
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    st.selected_streams = selected;
    S_OK
}

unsafe extern "win64" fn spl_get_selected_streams(
    this: usize,
    pw_stream_numbers: *mut u16,
    pw_num_streams: *mut u16,
) -> HRESULT {
    if pw_num_streams.is_null() {
        return E_POINTER;
    }
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let cap = std::ptr::read_unaligned(pw_num_streams) as usize;
    std::ptr::write_unaligned(pw_num_streams, st.selected_streams.len() as u16);
    if pw_stream_numbers.is_null() {
        return S_OK;
    }
    if cap < st.selected_streams.len() {
        return MF_E_BUFFERTOOSMALL;
    }
    for (i, &num) in st.selected_streams.iter().enumerate() {
        std::ptr::write_unaligned(pw_stream_numbers.add(i), num);
    }
    S_OK
}

unsafe extern "win64" fn spl_parse_data(
    this: usize,
    p_ibuffer: *mut c_void,
    cb_buffer_offset: u32,
    cb_length: u32,
) -> HRESULT {
    if p_ibuffer.is_null() {
        return E_POINTER;
    }
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let bytes = match read_buffer_bytes(p_ibuffer) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let start = (cb_buffer_offset as usize).min(bytes.len());
    let end = if cb_length == 0 {
        bytes.len()
    } else {
        start.saturating_add(cb_length as usize).min(bytes.len())
    };
    let slice = &bytes[start..end];
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    st.pending_bytes.extend_from_slice(slice);

    // Parse simple ASF data packets produced by our multiplexer or standard fixed-size packets.
    // Packet framing: [0x82, 0x00, 0x00, parse_info(2), send_time(4), duration(2), stream_num(1), media_obj(1), off(4), repl_len(1), payload_len(4), payload...]
    while st.pending_bytes.len() >= 22 {
        if st.pending_bytes[0] == 0x82 && st.pending_bytes[1] == 0x00 && st.pending_bytes[2] == 0x00
        {
            let send_time = u32::from_le_bytes([
                st.pending_bytes[5],
                st.pending_bytes[6],
                st.pending_bytes[7],
                st.pending_bytes[8],
            ]);
            let stream_num = (st.pending_bytes[11] & 0x7F) as u16;
            let payload_len = u32::from_le_bytes([
                st.pending_bytes[18],
                st.pending_bytes[19],
                st.pending_bytes[20],
                st.pending_bytes[21],
            ]) as usize;
            let total_pkt = st.packet_size.max(22 + payload_len);
            if st.pending_bytes.len() < 22 + payload_len {
                break;
            }
            let payload = st.pending_bytes[22..22 + payload_len].to_vec();
            let consume = total_pkt.min(st.pending_bytes.len());
            st.pending_bytes.drain(..consume);
            st.last_send_time_ms = send_time;
            if st.selected_streams.is_empty() || st.selected_streams.contains(&stream_num) {
                st.ready_samples
                    .push_back((stream_num, payload, (send_time as i64) * 10_000));
            }
        } else {
            break;
        }
    }
    S_OK
}

unsafe extern "win64" fn spl_get_next_sample(
    this: usize,
    pdw_status_flags: *mut u32,
    pw_stream_number: *mut u16,
    pp_isample: *mut *mut c_void,
) -> HRESULT {
    if pdw_status_flags.is_null() || pw_stream_number.is_null() || pp_isample.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status_flags, 0);
    std::ptr::write_unaligned(pw_stream_number, 0);
    write_null_out(pp_isample);

    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let next = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized {
            return MF_E_NOT_INITIALIZED;
        }
        let item = st.ready_samples.pop_front();
        let more = !st.ready_samples.is_empty();
        (item, more)
    };
    let (Some((snum, payload, pts)), more) = next else {
        return S_OK;
    };
    let mut sample: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateSample(&mut sample);
    if hr < 0 || sample.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let mut buf: *mut c_void = std::ptr::null_mut();
    let bhr = MFCreateMemoryBuffer(payload.len().max(1) as u32, &mut buf);
    if bhr < 0 || buf.is_null() {
        com_call_release(sample);
        return if bhr < 0 { bhr } else { E_OUTOFMEMORY };
    }
    let _ = write_buffer_bytes(buf, &payload);
    // IMFSample::AddBuffer is slot 42, SetSampleTime is slot 36.
    let _ = com_call_slot(sample, 42, buf as u64, 0, 0);
    com_call_release(buf);
    let _ = com_call_slot(sample, 36, pts as u64, 0, 0);

    std::ptr::write_unaligned(
        pdw_status_flags,
        if more { ASF_STATUSFLAGS_INCOMPLETE } else { 0 } | MFASFSPLITTER_PACKET_BOUNDARY,
    );
    std::ptr::write_unaligned(pw_stream_number, snum);
    std::ptr::write_unaligned(pp_isample, sample);
    S_OK
}

unsafe extern "win64" fn spl_flush(this: usize) -> HRESULT {
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.pending_bytes.clear();
    st.ready_samples.clear();
    S_OK
}

unsafe extern "win64" fn spl_get_last_send_time(
    this: usize,
    pdw_last_send_time: *mut u32,
) -> HRESULT {
    if pdw_last_send_time.is_null() {
        return E_POINTER;
    }
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let t = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_send_time_ms;
    std::ptr::write_unaligned(pdw_last_send_time, t);
    S_OK
}

fn asf_splitter_vtable() -> &'static [usize; 12] {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            spl_qi as *const () as usize,
            spl_add_ref as *const () as usize,
            spl_release as *const () as usize,
            spl_initialize as *const () as usize,
            spl_set_flags as *const () as usize,
            spl_get_flags as *const () as usize,
            spl_select_streams as *const () as usize,
            spl_get_selected_streams as *const () as usize,
            spl_parse_data as *const () as usize,
            spl_get_next_sample as *const () as usize,
            spl_flush as *const () as usize,
            spl_get_last_send_time as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFASFMultiplexer (12 slots)
// ============================================================================

struct AsfMuxState {
    initialized: bool,
    flags: u32,
    sync_tolerance_ms: u32,
    packet_size: usize,
    packets: VecDeque<Vec<u8>>,
    samples_processed: u32,
    dropped_samples: u32,
}

#[repr(C)]
struct AsfMuxObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsfMuxState>,
}

#[inline]
unsafe fn mux_ref<'a>(this: usize) -> Option<&'a AsfMuxObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfMuxObj))
    }
}

unsafe extern "win64" fn mux_qi(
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
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFASFMultiplexer {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn mux_add_ref(this: usize) -> u32 {
    mux_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn mux_release(this: usize) -> u32 {
    let Some(obj) = mux_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfMuxObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mux_initialize(this: usize, p_content_info: *mut c_void) -> HRESULT {
    if p_content_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    st.packets.clear();
    S_OK
}

unsafe extern "win64" fn mux_set_flags(this: usize, dw_flags: u32) -> HRESULT {
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags =
        dw_flags & MFASFMULTIPLEXER_AUTOADJUST_BITRATE;
    S_OK
}

unsafe extern "win64" fn mux_get_flags(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let flags = obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags;
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn mux_process_sample(
    this: usize,
    w_stream_number: u16,
    p_isample: *mut c_void,
    hns_timestamp_adjust: i64,
) -> HRESULT {
    if p_isample.is_null() {
        return E_POINTER;
    }
    if w_stream_number == 0 || w_stream_number > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let payload = match read_sample_bytes(p_isample) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let mut pts = 0i64;
    let _ = com_call_slot(p_isample, 35, (&mut pts as *mut i64) as u64, 0, 0);
    let send_time_ms = ((pts.saturating_add(hns_timestamp_adjust)).max(0) / 10_000) as u32;

    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    let mut pkt = Vec::with_capacity(22 + payload.len());
    pkt.extend_from_slice(&[0x82, 0x00, 0x00, 0x00, 0x5D]);
    pkt.extend_from_slice(&send_time_ms.to_le_bytes());
    pkt.extend_from_slice(&0u16.to_le_bytes()); // duration
    pkt.push((w_stream_number & 0x7F) as u8);
    pkt.push((st.samples_processed & 0xFF) as u8);
    pkt.extend_from_slice(&0u32.to_le_bytes()); // media object offset
    pkt.push(0); // replicated data len
    pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    pkt.extend_from_slice(&payload);
    if pkt.len() < st.packet_size {
        pkt.resize(st.packet_size, 0);
    }
    st.packets.push_back(pkt);
    st.samples_processed = st.samples_processed.wrapping_add(1);
    S_OK
}

unsafe extern "win64" fn mux_get_next_packet(
    this: usize,
    pdw_status_flags: *mut u32,
    pp_ipacket: *mut *mut c_void,
) -> HRESULT {
    if pdw_status_flags.is_null() || pp_ipacket.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status_flags, 0);
    write_null_out(pp_ipacket);
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let (pkt_opt, more) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized {
            return MF_E_NOT_INITIALIZED;
        }
        let p = st.packets.pop_front();
        let m = !st.packets.is_empty();
        (p, m)
    };
    let Some(pkt) = pkt_opt else {
        return S_OK;
    };
    let mut sample: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateSample(&mut sample);
    if hr < 0 || sample.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let mut buf: *mut c_void = std::ptr::null_mut();
    let bhr = MFCreateMemoryBuffer(pkt.len().max(1) as u32, &mut buf);
    if bhr < 0 || buf.is_null() {
        com_call_release(sample);
        return if bhr < 0 { bhr } else { E_OUTOFMEMORY };
    }
    let _ = write_buffer_bytes(buf, &pkt);
    let _ = com_call_slot(sample, 42, buf as u64, 0, 0);
    com_call_release(buf);
    std::ptr::write_unaligned(
        pdw_status_flags,
        if more { ASF_STATUSFLAGS_INCOMPLETE } else { 0 },
    );
    std::ptr::write_unaligned(pp_ipacket, sample);
    S_OK
}

unsafe extern "win64" fn mux_flush(this: usize) -> HRESULT {
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).packets.clear();
    S_OK
}

unsafe extern "win64" fn mux_end(this: usize, p_content_info: *mut c_void) -> HRESULT {
    if p_content_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    if !obj.state.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return MF_E_NOT_INITIALIZED;
    }
    S_OK
}

unsafe extern "win64" fn mux_get_statistics(
    this: usize,
    _w_stream_number: u16,
    p_mux_stats: *mut u32,
) -> HRESULT {
    if p_mux_stats.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    // ASF_MUX_STATISTICS: { DWORD cFramesWritten; DWORD cFramesDropped; }
    std::ptr::write_unaligned(p_mux_stats, st.samples_processed);
    std::ptr::write_unaligned(p_mux_stats.add(1), st.dropped_samples);
    S_OK
}

unsafe extern "win64" fn mux_set_sync_tolerance(
    this: usize,
    ms_sync_tolerance: u32,
) -> HRESULT {
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_tolerance_ms = ms_sync_tolerance;
    S_OK
}

fn asf_multiplexer_vtable() -> &'static [usize; 12] {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mux_qi as *const () as usize,
            mux_add_ref as *const () as usize,
            mux_release as *const () as usize,
            mux_initialize as *const () as usize,
            mux_set_flags as *const () as usize,
            mux_get_flags as *const () as usize,
            mux_process_sample as *const () as usize,
            mux_get_next_packet as *const () as usize,
            mux_flush as *const () as usize,
            mux_end as *const () as usize,
            mux_get_statistics as *const () as usize,
            mux_set_sync_tolerance as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFASFIndexer (16 slots)
// ============================================================================

struct AsfIndexerState {
    flags: u32,
    initialized: bool,
    index_position: u64,
    byte_streams: Vec<Arc<OwnedCom>>,
    entries: Vec<(i64, u64)>, // (timestamp_100ns, byte_offset)
    committed: bool,
}

#[repr(C)]
struct AsfIndexerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsfIndexerState>,
}

#[inline]
unsafe fn idx_ref<'a>(this: usize) -> Option<&'a AsfIndexerObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfIndexerObj))
    }
}

unsafe extern "win64" fn idx_qi(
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
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFASFIndexer {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn idx_add_ref(this: usize) -> u32 {
    idx_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn idx_release(this: usize) -> u32 {
    let Some(obj) = idx_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfIndexerObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn idx_set_flags(this: usize, dw_flags: u32) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags = dw_flags;
    S_OK
}

unsafe extern "win64" fn idx_get_flags(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let f = obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags;
    std::ptr::write_unaligned(pdw_flags, f);
    S_OK
}

unsafe extern "win64" fn idx_initialize(this: usize, p_content_info: *mut c_void) -> HRESULT {
    if p_content_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    S_OK
}

unsafe extern "win64" fn idx_get_index_position(
    this: usize,
    _p_content_info: *mut c_void,
    pcb_index_offset: *mut u64,
) -> HRESULT {
    if pcb_index_offset.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    std::ptr::write_unaligned(pcb_index_offset, st.index_position);
    S_OK
}

unsafe extern "win64" fn idx_set_index_byte_streams(
    this: usize,
    pp_byte_streams: *const *mut c_void,
    c_byte_streams: u32,
) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    if c_byte_streams > 0 && pp_byte_streams.is_null() {
        return E_POINTER;
    }
    let mut retained = Vec::with_capacity(c_byte_streams as usize);
    for i in 0..c_byte_streams as usize {
        let bs = std::ptr::read_unaligned(pp_byte_streams.add(i));
        if let Some(owned) = OwnedCom::retain(bs) {
            retained.push(owned);
        }
    }
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.byte_streams, retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn idx_get_index_byte_stream_count(
    this: usize,
    pc_byte_streams: *mut u32,
) -> HRESULT {
    if pc_byte_streams.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let n = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .byte_streams
        .len() as u32;
    std::ptr::write_unaligned(pc_byte_streams, n);
    S_OK
}

unsafe extern "win64" fn idx_get_index_status(
    this: usize,
    p_index_id: *const u8,
    pf_is_indexed: *mut BOOL,
    _pb_index_desc: *mut u8,
    pcb_index_desc: *mut u32,
) -> HRESULT {
    if p_index_id.is_null() || pf_is_indexed.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pf_is_indexed, if st.committed { TRUE } else { FALSE });
    if !pcb_index_desc.is_null() {
        std::ptr::write_unaligned(pcb_index_desc, 0);
    }
    S_OK
}

unsafe extern "win64" fn idx_set_index_status(
    this: usize,
    pb_index_desc: *const u8,
    _cb_index_desc: u32,
    _f_generate_index: BOOL,
) -> HRESULT {
    if pb_index_desc.is_null() {
        return E_POINTER;
    }
    if idx_ref(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn idx_get_seek_position_for_value(
    this: usize,
    pvar_value: *const u8,
    _p_index_id: *const u8,
    pcb_offset_within_data: *mut u64,
    phns_approx_time: *mut i64,
    pdw_payload_num: *mut u32,
) -> HRESULT {
    if pvar_value.is_null() || pcb_offset_within_data.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    if st.entries.is_empty() {
        return MF_E_ASF_NOINDEX;
    }
    let target_time = std::ptr::read_unaligned(pvar_value.add(8) as *const i64);
    let chosen = st
        .entries
        .iter()
        .rev()
        .find(|(t, _)| *t <= target_time)
        .or_else(|| st.entries.first());
    let Some(&(t, off)) = chosen else {
        return MF_E_ASF_OUTOFRANGE;
    };
    std::ptr::write_unaligned(pcb_offset_within_data, off);
    if !phns_approx_time.is_null() {
        std::ptr::write_unaligned(phns_approx_time, t);
    }
    if !pdw_payload_num.is_null() {
        std::ptr::write_unaligned(pdw_payload_num, 0);
    }
    S_OK
}

unsafe extern "win64" fn idx_generate_index_entries(
    this: usize,
    p_asf_packet_sample: *mut c_void,
) -> HRESULT {
    if p_asf_packet_sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let mut pts = 0i64;
    let _ = com_call_slot(p_asf_packet_sample, 35, (&mut pts as *mut i64) as u64, 0, 0);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    let off = (st.entries.len() as u64) * 3200;
    st.entries.push((pts, off));
    S_OK
}

unsafe extern "win64" fn idx_commit_index(this: usize, p_content_info: *mut c_void) -> HRESULT {
    if p_content_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    st.committed = true;
    S_OK
}

unsafe extern "win64" fn idx_get_index_write_space(
    this: usize,
    pcb_index_write_space: *mut u64,
) -> HRESULT {
    if pcb_index_write_space.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    // Simple Index Object header (56 bytes) + 6 bytes per entry.
    let space = 56u64 + (st.entries.len() as u64) * 6;
    std::ptr::write_unaligned(pcb_index_write_space, space);
    S_OK
}

unsafe extern "win64" fn idx_get_completed_index(
    this: usize,
    p_ibuffer: *mut c_void,
    cb_offset_within_index: u64,
) -> HRESULT {
    if p_ibuffer.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let bytes = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.committed {
            return MF_E_ASF_NOINDEX;
        }
        let total = 56 + st.entries.len() * 6;
        let mut out = vec![0u8; total];
        out[..16].copy_from_slice(&crate::misc::wmasf::ASF_SIMPLE_INDEX_OBJECT.to_bytes());
        out[16..24].copy_from_slice(&(total as u64).to_le_bytes());
        out[40..48].copy_from_slice(&10_000_000u64.to_le_bytes()); // 1s interval
        out[48..52].copy_from_slice(&1u32.to_le_bytes());
        out[52..56].copy_from_slice(&(st.entries.len() as u32).to_le_bytes());
        for (i, _) in st.entries.iter().enumerate() {
            let p = 56 + i * 6;
            out[p..p + 4].copy_from_slice(&(i as u32).to_le_bytes());
            out[p + 4..p + 6].copy_from_slice(&1u16.to_le_bytes());
        }
        out
    };
    let off = (cb_offset_within_index as usize).min(bytes.len());
    write_buffer_bytes(p_ibuffer, &bytes[off..])
}

fn asf_indexer_vtable() -> &'static [usize; 16] {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            idx_qi as *const () as usize,
            idx_add_ref as *const () as usize,
            idx_release as *const () as usize,
            idx_set_flags as *const () as usize,
            idx_get_flags as *const () as usize,
            idx_initialize as *const () as usize,
            idx_get_index_position as *const () as usize,
            idx_set_index_byte_streams as *const () as usize,
            idx_get_index_byte_stream_count as *const () as usize,
            idx_get_index_status as *const () as usize,
            idx_set_index_status as *const () as usize,
            idx_get_seek_position_for_value as *const () as usize,
            idx_generate_index_entries as *const () as usize,
            idx_commit_index as *const () as usize,
            idx_get_index_write_space as *const () as usize,
            idx_get_completed_index as *const () as usize,
        ])
    })
}

// ============================================================================
// ASF Media Sink (IMFFinalizableMediaSink + IMFMediaEventGenerator +
//                 IMFClockStateSink + per-stream IMFStreamSink/IMFMediaTypeHandler)
// ============================================================================

struct AsfSinkStream {
    id: u32,
    media_type: Option<Arc<OwnedCom>>,
    stream_event_queue: Arc<OwnedCom>,
}

struct AsfSinkState {
    shutdown: bool,
    finalized: bool,
    header_written: bool,
    data_obj_offset: u64,
    data_packets_written: u64,
    data_bytes_written: u64,
    bytestream: Arc<OwnedCom>,
    event_queue: Arc<OwnedCom>,
    clock: Option<Arc<OwnedCom>>,
    streams: Vec<AsfSinkStream>,
}

#[repr(C)]
struct AsfMediaSinkObj {
    vtbl_sink: *const usize,       // offset 0: IMFFinalizableMediaSink / IMFMediaSink
    vtbl_events: *const usize,     // offset 8: IMFMediaEventGenerator
    vtbl_clock_sink: *const usize, // offset 16: IMFClockStateSink
    refs: AtomicU32,
    state: Mutex<AsfSinkState>,
}

const ASF_SINK_OFF_EVENTS: usize = std::mem::offset_of!(AsfMediaSinkObj, vtbl_events);
const ASF_SINK_OFF_CLOCK: usize = std::mem::offset_of!(AsfMediaSinkObj, vtbl_clock_sink);

#[inline]
unsafe fn asf_sink_from_offset<'a>(this: usize, off: usize) -> Option<&'a AsfMediaSinkObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const AsfMediaSinkObj))
    }
}

#[repr(C)]
struct AsfStreamSinkObj {
    vtbl_stream: *const usize,       // offset 0: IMFStreamSink
    vtbl_type_handler: *const usize, // offset 8: IMFMediaTypeHandler
    refs: AtomicU32,
    parent_sink: usize, // AddRef'd AsfMediaSinkObj*
    stream_id: u32,
}

const ASF_STREAM_OFF_TH: usize = std::mem::offset_of!(AsfStreamSinkObj, vtbl_type_handler);

#[inline]
unsafe fn asf_stream_from_offset<'a>(this: usize, off: usize) -> Option<&'a AsfStreamSinkObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const AsfStreamSinkObj))
    }
}

unsafe fn bs_write_all(bs: *mut c_void, data: &[u8]) -> HRESULT {
    let mut written = 0u32;
    // IMFByteStream::Write is slot 12
    com_call_slot(
        bs,
        12,
        data.as_ptr() as u64,
        data.len() as u64,
        (&mut written as *mut u32) as u64,
    )
}

unsafe fn bs_get_pos(bs: *mut c_void) -> Result<u64, HRESULT> {
    let mut pos = 0u64;
    // IMFByteStream::GetCurrentPosition is slot 6
    let hr = com_call_slot(bs, 6, (&mut pos as *mut u64) as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(pos)
    }
}

unsafe fn bs_set_pos(bs: *mut c_void, pos: u64) -> HRESULT {
    // IMFByteStream::SetCurrentPosition is slot 7
    com_call_slot(bs, 7, pos, 0, 0)
}

unsafe extern "win64" fn asf_sink_qi_common(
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
    let Some(obj) = asf_sink_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown
        || iid == IID_IMFMediaSink
        || iid == IID_IMFFinalizableMediaSink
    {
        base
    } else if iid == IID_IMFMediaEventGenerator {
        base + ASF_SINK_OFF_EVENTS
    } else if iid == IID_IMFClockStateSink {
        base + ASF_SINK_OFF_CLOCK
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn asf_sink_add_ref_base(base: usize) -> u32 {
    asf_sink_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn asf_sink_release_base(base: usize) -> u32 {
    let Some(obj) = asf_sink_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut AsfMediaSinkObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn asf_sink_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    asf_sink_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn asf_sink_add_ref(this: usize) -> u32 {
    asf_sink_add_ref_base(this)
}
unsafe extern "win64" fn asf_sink_release(this: usize) -> u32 {
    asf_sink_release_base(this)
}

unsafe extern "win64" fn asf_sink_get_characteristics(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw, MEDIASINK_RATELESS);
    S_OK
}

unsafe extern "win64" fn asf_sink_add_stream_sink(
    this: usize,
    dw_stream_sink_id: u32,
    p_mt: *mut c_void,
    pp_stream_sink: *mut *mut c_void,
) -> HRESULT {
    if !pp_stream_sink.is_null() {
        write_null_out(pp_stream_sink);
    }
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut seq: *mut c_void = std::ptr::null_mut();
    let ehr = MFCreateEventQueue(&mut seq);
    if ehr < 0 || seq.is_null() {
        return if ehr < 0 { ehr } else { E_OUTOFMEMORY };
    }
    let Some(seq_owned) = OwnedCom::from_raw(seq) else {
        return E_OUTOFMEMORY;
    };
    let mt_owned = if !p_mt.is_null() {
        match media_type_clone(p_mt) {
            Ok(c) => Some(c),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let add_res = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            Err(MF_E_SHUTDOWN)
        } else if st.streams.iter().any(|s| s.id == dw_stream_sink_id) {
            Err(MF_E_STREAMSINK_EXISTS)
        } else {
            st.streams.push(AsfSinkStream {
                id: dw_stream_sink_id,
                media_type: mt_owned,
                stream_event_queue: seq_owned,
            });
            Ok(())
        }
    };
    if let Err(hr) = add_res {
        return hr;
    }
    if !pp_stream_sink.is_null() {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        let ss = Box::new(AsfStreamSinkObj {
            vtbl_stream: asf_stream_sink_vtable().as_ptr(),
            vtbl_type_handler: asf_type_handler_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            parent_sink: this,
            stream_id: dw_stream_sink_id,
        });
        std::ptr::write_unaligned(pp_stream_sink, Box::into_raw(ss) as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn asf_sink_remove_stream_sink(
    this: usize,
    dw_stream_sink_id: u32,
) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.streams
            .iter()
            .position(|s| s.id == dw_stream_sink_id)
            .map(|idx| st.streams.remove(idx))
    };
    let Some(s) = removed else {
        return MF_E_INVALIDSTREAMNUMBER;
    };
    let _ = com_call_slot(s.stream_event_queue.as_ptr(), 9, 0, 0, 0);
    drop(s);
    S_OK
}

unsafe extern "win64" fn asf_sink_get_stream_sink_count(
    this: usize,
    pc_count: *mut u32,
) -> HRESULT {
    if pc_count.is_null() {
        return E_POINTER;
    }
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pc_count, st.streams.len() as u32);
    S_OK
}

unsafe extern "win64" fn asf_sink_get_stream_sink_by_index(
    this: usize,
    dw_index: u32,
    pp_stream_sink: *mut *mut c_void,
) -> HRESULT {
    if pp_stream_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream_sink);
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let id = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        match st.streams.get(dw_index as usize) {
            Some(s) => s.id,
            None => return MF_E_INVALIDINDEX,
        }
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let ss = Box::new(AsfStreamSinkObj {
        vtbl_stream: asf_stream_sink_vtable().as_ptr(),
        vtbl_type_handler: asf_type_handler_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        parent_sink: this,
        stream_id: id,
    });
    std::ptr::write_unaligned(pp_stream_sink, Box::into_raw(ss) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn asf_sink_get_stream_sink_by_id(
    this: usize,
    dw_id: u32,
    pp_stream_sink: *mut *mut c_void,
) -> HRESULT {
    if pp_stream_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream_sink);
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if !st.streams.iter().any(|s| s.id == dw_id) {
            return MF_E_INVALIDSTREAMNUMBER;
        }
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let ss = Box::new(AsfStreamSinkObj {
        vtbl_stream: asf_stream_sink_vtable().as_ptr(),
        vtbl_type_handler: asf_type_handler_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        parent_sink: this,
        stream_id: dw_id,
    });
    std::ptr::write_unaligned(pp_stream_sink, Box::into_raw(ss) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn asf_sink_set_presentation_clock(
    this: usize,
    p_clock: *mut c_void,
) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let new_clock = OwnedCom::retain(p_clock);
    let old_clock = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            drop(new_clock);
            return MF_E_SHUTDOWN;
        }
        std::mem::replace(&mut st.clock, new_clock.clone())
    };
    let clock_sink_ptr = (this + ASF_SINK_OFF_CLOCK) as u64;
    if let Some(old) = old_clock {
        // IMFPresentationClock::RemoveClockStateSink is slot 12
        let _ = com_call_slot(old.as_ptr(), 12, clock_sink_ptr, 0, 0);
        drop(old);
    }
    if let Some(clk) = new_clock {
        // IMFPresentationClock::AddClockStateSink is slot 11
        let _ = com_call_slot(clk.as_ptr(), 11, clock_sink_ptr, 0, 0);
        drop(clk);
    }
    S_OK
}

unsafe extern "win64" fn asf_sink_get_presentation_clock(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.clock.clone()
    };
    let Some(clk) = clk else {
        return MF_E_NO_CLOCK;
    };
    std::ptr::write_unaligned(pp_clock, clk.clone_raw());
    S_OK
}

unsafe extern "win64" fn asf_sink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, old_clock, stream_eqs) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.shutdown = true;
        let eq = Arc::clone(&st.event_queue);
        let clk = st.clock.take();
        let seqs: Vec<Arc<OwnedCom>> = st
            .streams
            .iter()
            .map(|s| Arc::clone(&s.stream_event_queue))
            .collect();
        (eq, clk, seqs)
    };
    let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
    for seq in stream_eqs {
        let _ = com_call_slot(seq.as_ptr(), 9, 0, 0, 0);
    }
    if let Some(clk) = old_clock {
        let _ = com_call_slot(clk.as_ptr(), 12, (this + ASF_SINK_OFF_CLOCK) as u64, 0, 0);
    }
    S_OK
}

unsafe fn asf_sink_ensure_header(obj: &AsfMediaSinkObj) -> HRESULT {
    let (need_write, bs, stream_ids_and_mts) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.header_written {
            return S_OK;
        }
        let items: Vec<(u16, Option<Arc<OwnedCom>>)> = st
            .streams
            .iter()
            .map(|s| ((s.id.clamp(1, 127)) as u16, s.media_type.clone()))
            .collect();
        (true, Arc::clone(&st.bytestream), items)
    };
    if !need_write {
        return S_OK;
    }
    let mut specs: Vec<(u16, Guid, Vec<u8>)> = Vec::with_capacity(stream_ids_and_mts.len());
    for (snum, mt_opt) in stream_ids_and_mts {
        let asf_type = match mt_opt {
            Some(mt) => match media_type_get_guid(mt.as_ptr(), &MF_MT_MAJOR_TYPE) {
                Some(g) if g == MF_MEDIA_TYPE_VIDEO => ASF_VIDEO_MEDIA,
                _ => ASF_AUDIO_MEDIA,
            },
            None => ASF_AUDIO_MEDIA,
        };
        specs.push((snum, asf_type, Vec::new()));
    }
    let refs: Vec<(u16, Guid, &[u8])> = specs.iter().map(|(n, g, d)| (*n, *g, d.as_slice())).collect();
    let file_id = Guid::from_bytes(crate::misc::new_guid());
    let hdr_bytes = build_asf_header_bytes(file_id, 0, 3200, 3200, 128_000, &refs);
    let hr = bs_write_all(bs.as_ptr(), &hdr_bytes);
    if hr < 0 {
        return hr;
    }
    let data_off = bs_get_pos(bs.as_ptr()).unwrap_or(hdr_bytes.len() as u64);
    // Write 50-byte ASF Data Object header (16 GUID + 8 size + 16 FileID + 8 TotalPackets + 2 Reserved).
    let mut data_hdr = [0u8; 50];
    data_hdr[0..16].copy_from_slice(&ASF_DATA_OBJECT.to_bytes());
    data_hdr[16..24].copy_from_slice(&50u64.to_le_bytes());
    data_hdr[24..40].copy_from_slice(&file_id.to_bytes());
    data_hdr[48] = 0x01;
    data_hdr[49] = 0x01;
    let dhr = bs_write_all(bs.as_ptr(), &data_hdr);
    if dhr < 0 {
        return dhr;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.header_written = true;
    st.data_obj_offset = data_off;
    S_OK
}

unsafe extern "win64" fn asf_sink_begin_finalize(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let prep = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.finalized {
            Err(E_INVALIDARG)
        } else {
            st.finalized = true;
            Ok((
                st.header_written,
                Arc::clone(&st.bytestream),
                st.data_obj_offset,
                st.data_packets_written,
                st.data_bytes_written,
            ))
        }
    };
    let status = match prep {
        Err(e) => e,
        Ok((hdr_written, bs, data_off, pkt_count, data_bytes)) => {
            let mut st_hr = S_OK;
            if !hdr_written {
                st_hr = asf_sink_ensure_header(obj);
            }
            if st_hr >= 0 {
                let data_off = if hdr_written {
                    data_off
                } else {
                    obj.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .data_obj_offset
                };
                if let Ok(cur_pos) = bs_get_pos(bs.as_ptr()) {
                    let data_obj_size = 50u64.saturating_add(data_bytes);
                    if bs_set_pos(bs.as_ptr(), data_off + 16) >= 0 {
                        let _ = bs_write_all(bs.as_ptr(), &data_obj_size.to_le_bytes());
                    }
                    if bs_set_pos(bs.as_ptr(), data_off + 40) >= 0 {
                        let _ = bs_write_all(bs.as_ptr(), &pkt_count.to_le_bytes());
                    }
                    let _ = bs_set_pos(bs.as_ptr(), cur_pos);
                }
            }
            st_hr
        }
    };
    if !p_callback.is_null() {
        let mut ar: *mut c_void = std::ptr::null_mut();
        let hr = MFCreateAsyncResult(std::ptr::null_mut(), p_callback, punk_state, &mut ar);
        if hr < 0 {
            return hr;
        }
        let _ = com_call_slot(ar, 5, status as u32 as u64, 0, 0);
        let phr = MFPutWorkItemEx(MFASYNC_CALLBACK_QUEUE_STANDARD, ar);
        com_call_release(ar);
        return phr;
    }
    status
}

unsafe extern "win64" fn asf_sink_end_finalize(
    _this: usize,
    p_result: *mut c_void,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    com_call_slot(p_result, 4, 0, 0, 0)
}

fn asf_media_sink_vtable() -> &'static [usize; 14] {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            asf_sink_qi as *const () as usize,
            asf_sink_add_ref as *const () as usize,
            asf_sink_release as *const () as usize,
            asf_sink_get_characteristics as *const () as usize,
            asf_sink_add_stream_sink as *const () as usize,
            asf_sink_remove_stream_sink as *const () as usize,
            asf_sink_get_stream_sink_count as *const () as usize,
            asf_sink_get_stream_sink_by_index as *const () as usize,
            asf_sink_get_stream_sink_by_id as *const () as usize,
            asf_sink_set_presentation_clock as *const () as usize,
            asf_sink_get_presentation_clock as *const () as usize,
            asf_sink_shutdown as *const () as usize,
            asf_sink_begin_finalize as *const () as usize,
            asf_sink_end_finalize as *const () as usize,
        ])
    })
}

// --- ASF MediaSink IMFMediaEventGenerator (7 slots) ---

unsafe extern "win64" fn asf_ev_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < ASF_SINK_OFF_EVENTS {
        return E_INVALIDARG;
    }
    asf_sink_qi_common(this - ASF_SINK_OFF_EVENTS, riid, ppv)
}
unsafe extern "win64" fn asf_ev_add_ref(this: usize) -> u32 {
    if this < ASF_SINK_OFF_EVENTS {
        return 0;
    }
    asf_sink_add_ref_base(this - ASF_SINK_OFF_EVENTS)
}
unsafe extern "win64" fn asf_ev_release(this: usize) -> u32 {
    if this < ASF_SINK_OFF_EVENTS {
        return 0;
    }
    asf_sink_release_base(this - ASF_SINK_OFF_EVENTS)
}
unsafe extern "win64" fn asf_ev_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn asf_ev_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn asf_ev_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn asf_ev_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot_raw(
        eq.as_ptr(),
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

fn asf_events_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            asf_ev_qi as *const () as usize,
            asf_ev_add_ref as *const () as usize,
            asf_ev_release as *const () as usize,
            asf_ev_get_event as *const () as usize,
            asf_ev_begin_get_event as *const () as usize,
            asf_ev_end_get_event as *const () as usize,
            asf_ev_queue_event as *const () as usize,
        ])
    })
}

// --- ASF MediaSink IMFClockStateSink (8 slots, slot 7 bridged for f32) ---

unsafe extern "win64" fn asf_clk_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < ASF_SINK_OFF_CLOCK {
        return E_INVALIDARG;
    }
    asf_sink_qi_common(this - ASF_SINK_OFF_CLOCK, riid, ppv)
}
unsafe extern "win64" fn asf_clk_add_ref(this: usize) -> u32 {
    if this < ASF_SINK_OFF_CLOCK {
        return 0;
    }
    asf_sink_add_ref_base(this - ASF_SINK_OFF_CLOCK)
}
unsafe extern "win64" fn asf_clk_release(this: usize) -> u32 {
    if this < ASF_SINK_OFF_CLOCK {
        return 0;
    }
    asf_sink_release_base(this - ASF_SINK_OFF_CLOCK)
}

unsafe fn asf_broadcast_stream_event(obj: &AsfMediaSinkObj, met: u32) -> HRESULT {
    let eqs: Vec<Arc<OwnedCom>> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.streams
            .iter()
            .map(|s| Arc::clone(&s.stream_event_queue))
            .collect()
    };
    for eq in eqs {
        let _ = com_call_slot_raw(
            eq.as_ptr(),
            7,
            &[met as u64, &GUID_NULL as *const Guid as u64, S_OK as u32 as u64, 0],
        );
    }
    S_OK
}

unsafe extern "win64" fn asf_clk_on_start(this: usize, _systime: i64, _offset: i64) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    asf_broadcast_stream_event(obj, ME_STREAM_SINK_STARTED)
}
unsafe extern "win64" fn asf_clk_on_stop(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    asf_broadcast_stream_event(obj, ME_STREAM_SINK_STOPPED)
}
unsafe extern "win64" fn asf_clk_on_pause(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    asf_broadcast_stream_event(obj, ME_STREAM_SINK_PAUSED)
}
unsafe extern "win64" fn asf_clk_on_restart(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    asf_broadcast_stream_event(obj, ME_STREAM_SINK_STARTED)
}

unsafe extern "win64" fn asf_clk_on_set_rate(this: usize, _systime: i64, _rate: f32) -> HRESULT {
    if asf_sink_from_offset(this, ASF_SINK_OFF_CLOCK).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
crate::win64_bridge!(fn asf_clk_on_set_rate(usize, i64, f32) -> HRESULT);

fn asf_clock_sink_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            asf_clk_qi as *const () as usize,
            asf_clk_add_ref as *const () as usize,
            asf_clk_release as *const () as usize,
            asf_clk_on_start as *const () as usize,
            asf_clk_on_stop as *const () as usize,
            asf_clk_on_pause as *const () as usize,
            asf_clk_on_restart as *const () as usize,
            crate::bridge_entry!(asf_clk_on_set_rate) as usize,
        ])
    })
}

// --- ASF Stream Sink (13 slots) + MediaTypeHandler (9 slots) ---

unsafe extern "win64" fn asf_ss_qi_common(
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
    let Some(ss) = asf_stream_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IMFStreamSink || iid == IID_IMFMediaEventGenerator
    {
        base
    } else if iid == IID_IMFMediaTypeHandler {
        base + ASF_STREAM_OFF_TH
    } else {
        return E_NOINTERFACE;
    };
    ss.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn asf_ss_add_ref_base(base: usize) -> u32 {
    asf_stream_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn asf_ss_release_base(base: usize) -> u32 {
    let Some(ss) = asf_stream_from_offset(base, 0) else {
        return 0;
    };
    let prev = ss.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let boxed = Box::from_raw(base as *mut AsfStreamSinkObj);
        let parent = boxed.parent_sink;
        drop(boxed);
        if parent != 0 {
            asf_sink_release_base(parent);
        }
        0
    } else {
        prev - 1
    }
}

unsafe fn asf_ss_lookup_eq(ss: &AsfStreamSinkObj) -> Result<Arc<OwnedCom>, HRESULT> {
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return Err(MF_E_STREAMSINK_REMOVED);
    };
    let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return Err(MF_E_STREAMSINK_REMOVED);
    }
    st.streams
        .iter()
        .find(|s| s.id == ss.stream_id)
        .map(|s| Arc::clone(&s.stream_event_queue))
        .ok_or(MF_E_STREAMSINK_REMOVED)
}

unsafe extern "win64" fn asf_ss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    asf_ss_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn asf_ss_add_ref(this: usize) -> u32 {
    asf_ss_add_ref_base(this)
}
unsafe extern "win64" fn asf_ss_release(this: usize) -> u32 {
    asf_ss_release_base(this)
}
unsafe extern "win64" fn asf_ss_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match asf_ss_lookup_eq(ss) {
        Ok(eq) => com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn asf_ss_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match asf_ss_lookup_eq(ss) {
        Ok(eq) => com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn asf_ss_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match asf_ss_lookup_eq(ss) {
        Ok(eq) => com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn asf_ss_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match asf_ss_lookup_eq(ss) {
        Ok(eq) => com_call_slot_raw(
            eq.as_ptr(),
            7,
            &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn asf_ss_get_media_sink(this: usize, pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    if parent.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_STREAMSINK_REMOVED;
    }
    parent.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_sink, ss.parent_sink as *mut c_void);
    S_OK
}
unsafe extern "win64" fn asf_ss_get_identifier(this: usize, pdw_id: *mut u32) -> HRESULT {
    if pdw_id.is_null() {
        return E_POINTER;
    }
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pdw_id, ss.stream_id);
    S_OK
}
unsafe extern "win64" fn asf_ss_get_media_type_handler(
    this: usize,
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    if pp_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_handler);
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    ss.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_handler, (this + ASF_STREAM_OFF_TH) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn asf_ss_process_sample(this: usize, p_sample: *mut c_void) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let payload = match read_sample_bytes(p_sample) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let hdr_hr = asf_sink_ensure_header(parent);
    if hdr_hr < 0 {
        return hdr_hr;
    }
    let bs = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.bytestream)
    };
    let mut pts = 0i64;
    let _ = com_call_slot(p_sample, 35, (&mut pts as *mut i64) as u64, 0, 0);
    let send_ms = (pts.max(0) / 10_000) as u32;
    let mut pkt = Vec::with_capacity(22 + payload.len());
    pkt.extend_from_slice(&[0x82, 0x00, 0x00, 0x00, 0x5D]);
    pkt.extend_from_slice(&send_ms.to_le_bytes());
    pkt.extend_from_slice(&0u16.to_le_bytes());
    pkt.push((ss.stream_id.clamp(1, 127)) as u8);
    pkt.push(0);
    pkt.extend_from_slice(&0u32.to_le_bytes());
    pkt.push(0);
    pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    pkt.extend_from_slice(&payload);
    let whr = bs_write_all(bs.as_ptr(), &pkt);
    if whr >= 0 {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        st.data_packets_written = st.data_packets_written.saturating_add(1);
        st.data_bytes_written = st.data_bytes_written.saturating_add(pkt.len() as u64);
    }
    whr
}
unsafe extern "win64" fn asf_ss_place_marker(
    _this: usize,
    _marker_type: u32,
    _marker_val: *const u8,
    _ctx_val: *const u8,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn asf_ss_flush(this: usize) -> HRESULT {
    let Some(ss) = asf_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if asf_ss_lookup_eq(ss).is_err() {
        return MF_E_STREAMSINK_REMOVED;
    }
    S_OK
}

fn asf_stream_sink_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            asf_ss_qi as *const () as usize,
            asf_ss_add_ref as *const () as usize,
            asf_ss_release as *const () as usize,
            asf_ss_get_event as *const () as usize,
            asf_ss_begin_get_event as *const () as usize,
            asf_ss_end_get_event as *const () as usize,
            asf_ss_queue_event as *const () as usize,
            asf_ss_get_media_sink as *const () as usize,
            asf_ss_get_identifier as *const () as usize,
            asf_ss_get_media_type_handler as *const () as usize,
            asf_ss_process_sample as *const () as usize,
            asf_ss_place_marker as *const () as usize,
            asf_ss_flush as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn asf_th_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < ASF_STREAM_OFF_TH {
        return E_INVALIDARG;
    }
    asf_ss_qi_common(this - ASF_STREAM_OFF_TH, riid, ppv)
}
unsafe extern "win64" fn asf_th_add_ref(this: usize) -> u32 {
    if this < ASF_STREAM_OFF_TH {
        return 0;
    }
    asf_ss_add_ref_base(this - ASF_STREAM_OFF_TH)
}
unsafe extern "win64" fn asf_th_release(this: usize) -> u32 {
    if this < ASF_STREAM_OFF_TH {
        return 0;
    }
    asf_ss_release_base(this - ASF_STREAM_OFF_TH)
}
unsafe extern "win64" fn asf_th_is_supported(
    this: usize,
    p_mt: *mut c_void,
    pp_closest: *mut *mut c_void,
) -> HRESULT {
    if !pp_closest.is_null() {
        write_null_out(pp_closest);
    }
    if p_mt.is_null() {
        return E_POINTER;
    }
    if asf_stream_from_offset(this, ASF_STREAM_OFF_TH).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn asf_th_get_count(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(ss) = asf_stream_from_offset(this, ASF_STREAM_OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
    let has = st
        .streams
        .iter()
        .find(|s| s.id == ss.stream_id)
        .is_some_and(|s| s.media_type.is_some());
    std::ptr::write_unaligned(pdw, u32::from(has));
    S_OK
}
unsafe extern "win64" fn asf_th_get_by_index(
    this: usize,
    dw_index: u32,
    pp_mt: *mut *mut c_void,
) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    if dw_index != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    asf_th_get_current(this, pp_mt)
}
unsafe extern "win64" fn asf_th_set_current(this: usize, p_mt: *mut c_void) -> HRESULT {
    if p_mt.is_null() {
        return E_POINTER;
    }
    let Some(ss) = asf_stream_from_offset(this, ASF_STREAM_OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let cloned = match media_type_clone(p_mt) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stream) = st.streams.iter_mut().find(|s| s.id == ss.stream_id) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        stream.media_type.replace(cloned)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn asf_th_get_current(this: usize, pp_mt: *mut *mut c_void) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    let Some(ss) = asf_stream_from_offset(this, ASF_STREAM_OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let mt = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .iter()
            .find(|s| s.id == ss.stream_id)
            .and_then(|s| s.media_type.clone())
    };
    let Some(mt) = mt else {
        return MF_E_NOT_INITIALIZED;
    };
    std::ptr::write_unaligned(pp_mt, mt.clone_raw());
    S_OK
}
unsafe extern "win64" fn asf_th_get_major_type(this: usize, p_guid: *mut Guid) -> HRESULT {
    if p_guid.is_null() {
        return E_POINTER;
    }
    let Some(ss) = asf_stream_from_offset(this, ASF_STREAM_OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let mt = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .iter()
            .find(|s| s.id == ss.stream_id)
            .and_then(|s| s.media_type.clone())
    };
    let major = mt
        .and_then(|m| media_type_get_guid(m.as_ptr(), &MF_MT_MAJOR_TYPE))
        .unwrap_or(MF_MEDIA_TYPE_AUDIO);
    write_guid(p_guid, major);
    S_OK
}

fn asf_type_handler_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            asf_th_qi as *const () as usize,
            asf_th_add_ref as *const () as usize,
            asf_th_release as *const () as usize,
            asf_th_is_supported as *const () as usize,
            asf_th_get_count as *const () as usize,
            asf_th_get_by_index as *const () as usize,
            asf_th_set_current as *const () as usize,
            asf_th_get_current as *const () as usize,
            asf_th_get_major_type as *const () as usize,
        ])
    })
}

// ============================================================================
// Lightweight ASF MediaSource + IMFByteStreamHandler + IClassFactory
// ============================================================================

#[repr(C)]
struct AsfMediaSourceObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsfSourceState>,
}

struct AsfSourceState {
    shutdown: bool,
    event_queue: Arc<OwnedCom>,
    pd: Option<Arc<OwnedCom>>,
}

#[inline]
unsafe fn src_ref<'a>(this: usize) -> Option<&'a AsfMediaSourceObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfMediaSourceObj))
    }
}

unsafe extern "win64" fn src_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFMediaEventGenerator || iid == IID_IMFMediaSource {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn src_add_ref(this: usize) -> u32 {
    src_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn src_release(this: usize) -> u32 {
    let Some(obj) = src_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfMediaSourceObj);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn src_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn src_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn src_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn src_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot_raw(
        eq.as_ptr(),
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}
unsafe extern "win64" fn src_get_characteristics(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    // MFMEDIASOURCE_CAN_SEEK (0x2) | MFMEDIASOURCE_CAN_PAUSE (0x8)
    std::ptr::write_unaligned(pdw, 0x0A);
    S_OK
}
unsafe extern "win64" fn src_create_pd(this: usize, pp_pd: *mut *mut c_void) -> HRESULT {
    if pp_pd.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_pd);
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    let pd = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.pd.clone()
    };
    let Some(pd) = pd else {
        return MF_E_NOT_INITIALIZED;
    };
    // IMFPresentationDescriptor::Clone is slot 37 (0..=37)
    let mut cloned: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(pd.as_ptr(), 37, (&mut cloned as *mut *mut c_void) as u64, 0, 0);
    if hr >= 0 && !cloned.is_null() {
        std::ptr::write_unaligned(pp_pd, cloned);
        S_OK
    } else {
        std::ptr::write_unaligned(pp_pd, pd.clone_raw());
        S_OK
    }
}
unsafe extern "win64" fn src_start(
    this: usize,
    _p_pd: *mut c_void,
    _p_guid_time: *const Guid,
    _p_var_pos: *const u8,
) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}
unsafe extern "win64" fn src_pause(this: usize) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}
unsafe extern "win64" fn src_stop(this: usize) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}
unsafe extern "win64" fn src_shutdown(this: usize) -> HRESULT {
    let Some(obj) = src_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.shutdown = true;
        Arc::clone(&st.event_queue)
    };
    let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
    S_OK
}

fn asf_media_source_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            src_qi as *const () as usize,
            src_add_ref as *const () as usize,
            src_release as *const () as usize,
            src_get_event as *const () as usize,
            src_begin_get_event as *const () as usize,
            src_end_get_event as *const () as usize,
            src_queue_event as *const () as usize,
            src_get_characteristics as *const () as usize,
            src_create_pd as *const () as usize,
            src_start as *const () as usize,
            src_stop as *const () as usize,  // slot 10: Stop
            src_pause as *const () as usize, // slot 11: Pause
            src_shutdown as *const () as usize,
        ])
    })
}

// --- IMFByteStreamHandler (7 slots) ---

#[repr(C)]
struct AsfByteStreamHandlerObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

#[inline]
unsafe fn bsh_ref<'a>(this: usize) -> Option<&'a AsfByteStreamHandlerObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfByteStreamHandlerObj))
    }
}

unsafe extern "win64" fn bsh_qi(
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
    let Some(obj) = bsh_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFByteStreamHandler {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn bsh_add_ref(this: usize) -> u32 {
    bsh_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn bsh_release(this: usize) -> u32 {
    let Some(obj) = bsh_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfByteStreamHandlerObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn bsh_begin_create_object(
    this: usize,
    p_byte_stream: *mut c_void,
    _pwsz_url: *const u16,
    _dw_flags: u32,
    _p_props: *mut c_void,
    pp_cancel_cookie: *mut *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    if !pp_cancel_cookie.is_null() {
        write_null_out(pp_cancel_cookie);
    }
    if bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_byte_stream.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }

    // Read leading ASF header bytes from IMFByteStream (slot 9: Read).
    let mut header_probe = [0u8; 4096];
    let mut bytes_read = 0u32;
    let rhr = com_call_slot(
        p_byte_stream,
        9,
        header_probe.as_mut_ptr() as u64,
        header_probe.len() as u64,
        (&mut bytes_read as *mut u32) as u64,
    );
    let n = (bytes_read as usize).min(header_probe.len());
    let (status, source_obj): (HRESULT, *mut c_void) = if rhr < 0 || n < ASF_MIN_HEADER_SIZE {
        (MF_E_UNSUPPORTED_BYTESTREAM_TYPE, std::ptr::null_mut())
    } else {
        match parse_asf_header(&header_probe[..n]) {
            Ok(info) => {
                let mut eq: *mut c_void = std::ptr::null_mut();
                if MFCreateEventQueue(&mut eq) >= 0 && !eq.is_null() {
                    if let Some(eq_owned) = OwnedCom::from_raw(eq) {
                        let mut ci: *mut c_void = std::ptr::null_mut();
                        let pd_owned = if MFCreateASFContentInfo(&mut ci) >= 0 && !ci.is_null() {
                            let prof = build_profile_from_asf_info(&info);
                            if let Some(p) = prof {
                                let _ = com_call_slot(ci, 7, p.as_ptr() as u64, 0, 0);
                            }
                            let mut pd: *mut c_void = std::ptr::null_mut();
                            let _ = com_call_slot(
                                ci,
                                8,
                                (&mut pd as *mut *mut c_void) as u64,
                                0,
                                0,
                            );
                            com_call_release(ci);
                            OwnedCom::from_raw(pd)
                        } else {
                            None
                        };
                        let src = Box::new(AsfMediaSourceObj {
                            vtbl: asf_media_source_vtable().as_ptr(),
                            refs: AtomicU32::new(1),
                            state: Mutex::new(AsfSourceState {
                                shutdown: false,
                                event_queue: eq_owned,
                                pd: pd_owned,
                            }),
                        });
                        (S_OK, Box::into_raw(src) as *mut c_void)
                    } else {
                        (E_OUTOFMEMORY, std::ptr::null_mut())
                    }
                } else {
                    (E_OUTOFMEMORY, std::ptr::null_mut())
                }
            }
            Err(_) => (MF_E_UNSUPPORTED_BYTESTREAM_TYPE, std::ptr::null_mut()),
        }
    };

    let mut ar: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAsyncResult(source_obj, p_callback, punk_state, &mut ar);
    if !source_obj.is_null() {
        com_call_release(source_obj);
    }
    if hr < 0 {
        return hr;
    }
    let _ = com_call_slot(ar, 5, status as u32 as u64, 0, 0);
    let phr = MFPutWorkItemEx(MFASYNC_CALLBACK_QUEUE_STANDARD, ar);
    com_call_release(ar);
    phr
}

unsafe extern "win64" fn bsh_end_create_object(
    this: usize,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_result.is_null() || p_object_type.is_null() || pp_object.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_object);
    std::ptr::write_unaligned(p_object_type, MF_OBJECT_MEDIASOURCE);
    let status = com_call_slot(p_result, 4, 0, 0, 0);
    if status < 0 {
        return status;
    }
    let mut obj: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(p_result, 6, (&mut obj as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    std::ptr::write_unaligned(pp_object, obj);
    S_OK
}

unsafe extern "win64" fn bsh_cancel_object_creation(
    this: usize,
    _p_cookie: *mut c_void,
) -> HRESULT {
    if bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    MF_E_NOT_FOUND
}

unsafe extern "win64" fn bsh_get_max_bytes(this: usize, pqw_bytes: *mut u64) -> HRESULT {
    if pqw_bytes.is_null() {
        return E_POINTER;
    }
    if bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pqw_bytes, ASF_MIN_HEADER_SIZE as u64);
    S_OK
}

fn asf_bsh_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            bsh_qi as *const () as usize,
            bsh_add_ref as *const () as usize,
            bsh_release as *const () as usize,
            bsh_begin_create_object as *const () as usize,
            bsh_end_create_object as *const () as usize,
            bsh_cancel_object_creation as *const () as usize,
            bsh_get_max_bytes as *const () as usize,
        ])
    })
}

// --- IClassFactory ---

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct AsfClassFactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

#[inline]
unsafe fn cf_ref<'a>(this: usize) -> Option<&'a AsfClassFactoryObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsfClassFactoryObj))
    }
}

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = cf_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    cf_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    let Some(obj) = cf_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AsfClassFactoryObj);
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
    let mut handler: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateASFByteStreamHandler(&mut handler);
    if hr < 0 || handler.is_null() {
        return hr;
    }
    let qhr = com_call_qi(handler, riid, ppv);
    com_call_release(handler);
    qhr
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

fn asf_cf_vtable() -> &'static [usize; 5] {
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
// Exported Functions (`mfasfsrcsnk.dll`)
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
    if clsid != CLSID_AsfByteStreamPlugin {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory = Box::new(AsfClassFactoryObj {
        vtbl: asf_cf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
    });
    let ptr = Box::into_raw(factory) as *mut c_void;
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

pub unsafe extern "win64" fn MFCreateASFByteStreamHandler(
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    if pp_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_handler);
    let obj = Box::new(AsfByteStreamHandlerObj {
        vtbl: asf_bsh_vtable().as_ptr(),
        refs: AtomicU32::new(1),
    });
    std::ptr::write_unaligned(pp_handler, Box::into_raw(obj) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFMediaSink(
    p_i_byte_stream: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    if p_i_byte_stream.is_null() || pp_i_media_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_media_sink);
    let mut caps = 0u32;
    let chr = com_call_slot(p_i_byte_stream, 3, (&mut caps as *mut u32) as u64, 0, 0);
    if chr < 0 {
        return chr;
    }
    if (caps & MFBYTESTREAM_IS_WRITABLE) == 0 {
        return E_INVALIDARG;
    }
    let Some(bs) = OwnedCom::retain(p_i_byte_stream) else {
        return E_POINTER;
    };
    let mut eq: *mut c_void = std::ptr::null_mut();
    let ehr = MFCreateEventQueue(&mut eq);
    if ehr < 0 || eq.is_null() {
        return if ehr < 0 { ehr } else { E_OUTOFMEMORY };
    }
    let Some(eq_owned) = OwnedCom::from_raw(eq) else {
        return E_OUTOFMEMORY;
    };
    let obj = Box::new(AsfMediaSinkObj {
        vtbl_sink: asf_media_sink_vtable().as_ptr(),
        vtbl_events: asf_events_vtable().as_ptr(),
        vtbl_clock_sink: asf_clock_sink_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsfSinkState {
            shutdown: false,
            finalized: false,
            header_written: false,
            data_obj_offset: 0,
            data_packets_written: 0,
            data_bytes_written: 0,
            bytestream: bs,
            event_queue: eq_owned,
            clock: None,
            streams: Vec::new(),
        }),
    });
    std::ptr::write_unaligned(pp_i_media_sink, Box::into_raw(obj) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFContentInfo(
    pp_i_contentinfo: *mut *mut c_void,
) -> HRESULT {
    if pp_i_contentinfo.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_contentinfo);
    let obj = Box::new(AsfContentInfoObj {
        vtbl: asf_content_info_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsfContentInfoState {
            header_info: None,
            raw_header: Vec::new(),
            profile: None,
            packet_size: 3200,
        }),
    });
    std::ptr::write_unaligned(pp_i_contentinfo, Box::into_raw(obj) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFProfile(pp_i_profile: *mut *mut c_void) -> HRESULT {
    if pp_i_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_profile);
    std::ptr::write_unaligned(pp_i_profile, alloc_asf_profile());
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFProfileFromPresentationDescriptor(
    p_ipd: *mut c_void,
    pp_i_profile: *mut *mut c_void,
) -> HRESULT {
    if p_ipd.is_null() || pp_i_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_profile);
    let mut sd_count = 0u32;
    // IMFPresentationDescriptor::GetStreamDescriptorCount is slot 33
    let hr = com_call_slot(p_ipd, 33, (&mut sd_count as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let prof = alloc_asf_profile();
    for i in 0..sd_count {
        let mut selected: BOOL = FALSE;
        let mut sd: *mut c_void = std::ptr::null_mut();
        // IMFPresentationDescriptor::GetStreamDescriptorByIndex is slot 34
        if com_call_slot(
            p_ipd,
            34,
            i as u64,
            (&mut selected as *mut BOOL) as u64,
            (&mut sd as *mut *mut c_void) as u64,
        ) >= 0
            && !sd.is_null()
        {
            let mut s_id = (i + 1).clamp(1, 127);
            // IMFStreamDescriptor::GetStreamIdentifier is slot 33
            let _ = com_call_slot(sd, 33, (&mut s_id as *mut u32) as u64, 0, 0);
            let mut mth: *mut c_void = std::ptr::null_mut();
            // IMFStreamDescriptor::GetMediaTypeHandler is slot 34
            if com_call_slot(sd, 34, (&mut mth as *mut *mut c_void) as u64, 0, 0) >= 0
                && !mth.is_null()
            {
                let mut mt: *mut c_void = std::ptr::null_mut();
                // IMFMediaTypeHandler::GetCurrentMediaType (slot 7), fallback GetMediaTypeByIndex (slot 5)
                if com_call_slot(mth, 7, (&mut mt as *mut *mut c_void) as u64, 0, 0) < 0
                    || mt.is_null()
                {
                    let _ = com_call_slot(
                        mth,
                        5,
                        0,
                        (&mut mt as *mut *mut c_void) as u64,
                        0,
                    );
                }
                if !mt.is_null() {
                    if let Ok(sc) = alloc_asf_stream_config(mt, (s_id.clamp(1, 127)) as u16) {
                        let _ = com_call_slot(prof, 36, sc as u64, 0, 0);
                        com_call_release(sc);
                    }
                    com_call_release(mt);
                }
                com_call_release(mth);
            }
            com_call_release(sd);
        }
    }
    std::ptr::write_unaligned(pp_i_profile, prof);
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFSplitter(pp_i_splitter: *mut *mut c_void) -> HRESULT {
    if pp_i_splitter.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_splitter);
    let obj = Box::new(AsfSplitterObj {
        vtbl: asf_splitter_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsfSplitterState {
            initialized: false,
            flags: 0,
            selected_streams: Vec::new(),
            packet_size: 3200,
            pending_bytes: Vec::new(),
            ready_samples: VecDeque::new(),
            last_send_time_ms: 0,
        }),
    });
    std::ptr::write_unaligned(pp_i_splitter, Box::into_raw(obj) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFMultiplexer(
    pp_i_multiplexer: *mut *mut c_void,
) -> HRESULT {
    if pp_i_multiplexer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_multiplexer);
    let obj = Box::new(AsfMuxObj {
        vtbl: asf_multiplexer_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsfMuxState {
            initialized: false,
            flags: 0,
            sync_tolerance_ms: 3000,
            packet_size: 3200,
            packets: VecDeque::new(),
            samples_processed: 0,
            dropped_samples: 0,
        }),
    });
    std::ptr::write_unaligned(pp_i_multiplexer, Box::into_raw(obj) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFIndexer(pp_i_indexer: *mut *mut c_void) -> HRESULT {
    if pp_i_indexer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_i_indexer);
    let obj = Box::new(AsfIndexerObj {
        vtbl: asf_indexer_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsfIndexerState {
            flags: 0,
            initialized: false,
            index_position: 0,
            byte_streams: Vec::new(),
            entries: Vec::new(),
            committed: false,
        }),
    });
    std::ptr::write_unaligned(pp_i_indexer, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mfplat::format_helpers::MF_AUDIO_FORMAT_PCM;
    use crate::misc::mfplat::MF_MT_SUBTYPE;

    #[test]
    fn dll_get_class_object_creates_asf_byte_stream_handler() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_AsfByteStreamPlugin, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let mut bsh: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(
                cf,
                3,
                0,
                &IID_IMFByteStreamHandler as *const Guid as u64,
                (&mut bsh as *mut *mut c_void) as u64,
            );
            assert_eq!(hr, S_OK);
            assert!(!bsh.is_null());

            let mut max_bytes = 0u64;
            assert_eq!(
                com_call_slot(bsh, 6, (&mut max_bytes as *mut u64) as u64, 0, 0),
                S_OK
            );
            assert_eq!(max_bytes, ASF_MIN_HEADER_SIZE as u64);

            com_call_release(bsh);
            com_call_release(cf);
        }
    }

    #[test]
    fn asf_profile_and_content_info_header_roundtrip() {
        unsafe {
            let mut prof: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFProfile(&mut prof), S_OK);

            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            assert_eq!(media_type_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO), S_OK);
            assert_eq!(media_type_set_guid(mt, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM), S_OK);

            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(prof, 38, mt as u64, (&mut sc as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(sc, 35, 1, 0, 0), S_OK); // SetStreamNumber(1)
            assert_eq!(com_call_slot(prof, 36, sc as u64, 0, 0), S_OK); // SetStream

            let mut count = 0u32;
            assert_eq!(com_call_slot(prof, 33, (&mut count as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(count, 1);

            let mut ci: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFContentInfo(&mut ci), S_OK);
            assert_eq!(com_call_slot(ci, 7, prof as u64, 0, 0), S_OK); // SetProfile

            let mut hdr_sz = 0u32;
            assert_eq!(
                com_call_slot(ci, 5, 0, (&mut hdr_sz as *mut u32) as u64, 0),
                S_OK
            );
            assert!(hdr_sz >= ASF_MIN_HEADER_SIZE as u32);

            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(hdr_sz, &mut buf), S_OK);
            assert_eq!(
                com_call_slot(ci, 5, buf as u64, (&mut hdr_sz as *mut u32) as u64, 0),
                S_OK
            );

            // Parse generated header in a second ContentInfo instance
            let mut ci2: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFContentInfo(&mut ci2), S_OK);
            let mut queried_sz = 0u64;
            assert_eq!(
                com_call_slot(ci2, 3, buf as u64, (&mut queried_sz as *mut u64) as u64, 0),
                S_OK
            );
            assert_eq!(queried_sz, hdr_sz as u64);
            assert_eq!(com_call_slot(ci2, 4, buf as u64, 0, 0), S_OK);

            // GeneratePresentationDescriptor -> MFCreateASFProfileFromPresentationDescriptor
            let mut pd: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(ci2, 8, (&mut pd as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            assert!(!pd.is_null());

            let mut prof2: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFProfileFromPresentationDescriptor(pd, &mut prof2), S_OK);
            let mut count2 = 0u32;
            assert_eq!(com_call_slot(prof2, 33, (&mut count2 as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(count2, 1);

            com_call_release(prof2);
            com_call_release(pd);
            com_call_release(ci2);
            com_call_release(buf);
            com_call_release(ci);
            com_call_release(sc);
            com_call_release(mt);
            com_call_release(prof);
        }
    }

    #[test]
    fn asf_multiplexer_and_splitter_packet_roundtrip() {
        unsafe {
            let mut ci: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFContentInfo(&mut ci), S_OK);
            let mut mux: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFMultiplexer(&mut mux), S_OK);
            assert_eq!(com_call_slot(mux, 3, ci as u64, 0, 0), S_OK);

            // Feed a sample into stream 1
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(16, &mut buf), S_OK);
            assert_eq!(write_buffer_bytes(buf, b"ASF-TEST-PAYLOAD"), S_OK);
            assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(sample, 36, 500_000, 0, 0), S_OK); // 50ms
            com_call_release(buf);

            assert_eq!(com_call_slot(mux, 6, 1, sample as u64, 0), S_OK);
            com_call_release(sample);

            let mut status_flags = 0u32;
            let mut pkt_sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    mux,
                    7,
                    (&mut status_flags as *mut u32) as u64,
                    (&mut pkt_sample as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!pkt_sample.is_null());

            // Extract packet buffer and feed into IMFASFSplitter
            let mut pkt_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(pkt_sample, 41, (&mut pkt_buf as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );

            let mut spl: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFSplitter(&mut spl), S_OK);
            assert_eq!(com_call_slot(spl, 3, ci as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(spl, 8, pkt_buf as u64, 0, 0), S_OK);

            let mut spl_flags = 0u32;
            let mut out_stream = 0u16;
            let mut out_sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    spl,
                    9,
                    (&mut spl_flags as *mut u32) as u64,
                    (&mut out_stream as *mut u16) as u64,
                    (&mut out_sample as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_eq!(out_stream, 1);
            assert!(!out_sample.is_null());
            let recovered = read_sample_bytes(out_sample).unwrap();
            assert_eq!(recovered, b"ASF-TEST-PAYLOAD");

            let mut last_send = 0u32;
            assert_eq!(
                com_call_slot(spl, 11, (&mut last_send as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(last_send, 50);

            // Verify indexer creation & commit
            let mut idx: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFIndexer(&mut idx), S_OK);
            assert_eq!(com_call_slot(idx, 5, ci as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(idx, 12, out_sample as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(idx, 13, ci as u64, 0, 0), S_OK);
            let mut write_space = 0u64;
            assert_eq!(
                com_call_slot(idx, 14, (&mut write_space as *mut u64) as u64, 0, 0),
                S_OK
            );
            assert_eq!(write_space, 62);

            com_call_release(idx);
            com_call_release(out_sample);
            com_call_release(pkt_buf);
            com_call_release(pkt_sample);
            com_call_release(spl);
            com_call_release(mux);
            com_call_release(ci);
        }
    }

    #[test]
    fn asf_source_create_pd_clones_at_slot_37_and_parse_header_rejects_overflow() {
        unsafe {
            // 1. ParseHeader rejects overflowing or oversized guest header offsets without panicking
            let mut ci: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFContentInfo(&mut ci), S_OK);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(32, &mut buf), S_OK);
            assert_eq!(write_buffer_bytes(buf, &[0u8; 32]), S_OK);
            assert_eq!(com_call_slot(ci, 4, buf as u64, u64::MAX, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(ci, 4, buf as u64, 128 * 1024 * 1024, 0), E_INVALIDARG);
            com_call_release(buf);
            com_call_release(ci);

            // 2. AsfMediaSourceObj::CreatePresentationDescriptor calls slot 37 (Clone) safely
            let mut eq: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateEventQueue(&mut eq), S_OK);
            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            assert_eq!(media_type_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO), S_OK);
            let mut sd: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateStreamDescriptor(1, 1, &mt, &mut sd), S_OK);
            let mut pd: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreatePresentationDescriptor(1, &sd, &mut pd), S_OK);
            com_call_release(sd);
            com_call_release(mt);

            let src = Box::new(AsfMediaSourceObj {
                vtbl: asf_media_source_vtable().as_ptr(),
                refs: AtomicU32::new(1),
                state: Mutex::new(AsfSourceState {
                    shutdown: false,
                    event_queue: OwnedCom::from_raw(eq).unwrap(),
                    pd: OwnedCom::from_raw(pd),
                }),
            });
            let src_ptr = Box::into_raw(src) as *mut c_void;
            let mut cloned_pd: *mut c_void = std::ptr::null_mut();
            // IMFMediaSource::CreatePresentationDescriptor is slot 8
            assert_eq!(
                com_call_slot(src_ptr, 8, (&mut cloned_pd as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            assert!(!cloned_pd.is_null());
            let mut sd_cnt = 0u32;
            assert_eq!(
                com_call_slot(cloned_pd, 33, (&mut sd_cnt as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(sd_cnt, 1);
            com_call_release(cloned_pd);

            // 3. Verify IMFMediaSource vtable order: slot 10 = Stop, slot 11 = Pause
            let vt = asf_media_source_vtable();
            assert_eq!(vt[10], src_stop as *const () as usize);
            assert_eq!(vt[11], src_pause as *const () as usize);
            assert_eq!(com_call_slot(src_ptr, 10, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(src_ptr, 11, 0, 0, 0), S_OK);
            com_call_release(src_ptr);

            // 4. Verify IID_IMFASFIndexer matches Windows SDK wmcontainer.h GUID
            let mut idx: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFIndexer(&mut idx), S_OK);
            let sdk_iid = guid("53590f48-dc3b-4297-813f-787761ad7b3e");
            let mut idx_qi: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(idx, &sdk_iid, &mut idx_qi), S_OK);
            assert!(!idx_qi.is_null());
            com_call_release(idx_qi);
            com_call_release(idx);
        }
    }
}
