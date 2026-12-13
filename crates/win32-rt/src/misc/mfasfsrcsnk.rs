// Ported from Wine 11.23 dlls/mfasfsrcsnk/ (LGPL-2.1-or-later)
//! `mfasfsrcsnk.dll`: Media Foundation ASF Byte Stream Handler, Media Sink, ContentInfo,
//! Profile, StreamConfig, Splitter, Multiplexer, and Indexer COM implementations.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod formats;
mod framing;
mod header;
mod header_input;
mod indexer;
mod mutual_exclusion;
mod packet;
mod sink_info;
mod sink_writer;
mod source;
mod temporal;
pub(crate) use source::open_asf_stream;

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mf::{
    check_hr, receive_com,
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFStreamSink,
    MEDIASINK_RATELESS, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mferror::{
    MF_E_ASF_INVALIDDATA, MF_E_ASF_MISSINGDATA, MF_E_ASF_OUTOFRANGE, MF_E_BUFFERTOOSMALL,
    MF_E_INVALIDINDEX, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_FOUND, MF_E_NOT_INITIALIZED,
    MF_E_INVALIDREQUEST, MF_E_NOTACCEPTING, MF_E_NO_CLOCK, MF_E_NO_MORE_TYPES, MF_E_SHUTDOWN, MF_E_STREAMSINK_EXISTS,
    MF_E_STREAMSINK_REMOVED, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
};
use crate::misc::mfplat::sink_io::{self, bs_write_all, bs_get_pos, bs_set_pos, read_sample_bytes, read_buffer_bytes};
use crate::misc::mfplat::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use crate::misc::mfplat::format_helpers::{MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO};
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFMediaTypeHandler, MFCreateEventQueue,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample,
    MFCreateStreamDescriptor, MFInitMediaTypeFromWaveFormatEx, MF_MT_MAJOR_TYPE,
};
use crate::misc::wmasf::{
    parse_asf_header, parse_asf_header_size, AsfHeaderInfo,
    ASF_AUDIO_MEDIA, ASF_MIN_HEADER_SIZE, ASF_VIDEO_MEDIA,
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

const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
const ASF_STATUSFLAGS_INCOMPLETE: u32 = 0x1;
const MF_E_FLUSH_NEEDED: HRESULT = 0xc00d_4653u32 as HRESULT;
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
    if !src.is_empty() {
        if data_ptr.is_null() {
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            return E_INVALIDARG;
        }
        std::ptr::copy_nonoverlapping(src.as_ptr(), data_ptr, src.len());
    }
    let hr = com_call_slot(buf, 4, 0, 0, 0);
    if hr < 0 {
        return hr;
    }
    // IMFMediaBuffer::SetCurrentLength is slot 6
    com_call_slot(buf, 6, src.len() as u64, 0, 0)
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
    let Some(major) = media_type_get_guid(p_mt, &MF_MT_MAJOR_TYPE) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    let cloned = match media_type_clone(p_mt) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.stream_type = major;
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
    let hr = com_call_slot(this as *mut c_void, 32, new_ptr as u64, 0, 0);
    if hr < 0 {
        com_call_release(new_ptr);
        return hr;
    }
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
    let stream_type = media_type_get_guid(mt, &MF_MT_MAJOR_TYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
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
        // https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-imfasfprofile-createstream
        return E_INVALIDARG;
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
    _pp_prio: *mut *mut c_void,
) -> HRESULT {
    // The output is reserved on Windows. Existing prioritization objects
    // can be attached through AddStreamPrioritization.
    // https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-imfasfprofile-createstreamprioritization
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
    let (streams_snap, mutex_snap, priority_snap) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.streams.clone(), st.mutex_objects.clone(), st.prioritization.clone())
    };
    // Each clone is a separate editable object, including the mutual
    // exclusion records that determine the available bandwidth choices.
    let copy = |value: &OwnedCom, slot: usize| -> Result<Arc<OwnedCom>, HRESULT> {
        let cloned = receive_com(|out| com_call_slot(value.as_ptr(), slot, out as u64, 0, 0))?;
        OwnedCom::from_raw(cloned.into_raw()).ok_or(E_FAIL)
    };
    let mut new_streams = Vec::with_capacity(streams_snap.len());
    for (num, sc) in streams_snap {
        match copy(&sc, 42) {
            Ok(stream) => new_streams.push((num, stream)),
            Err(hr) => return hr,
        }
    }
    let mut mutex_objects = Vec::with_capacity(mutex_snap.len());
    for object in mutex_snap {
        match copy(&object, 11) {
            Ok(mutex) => mutex_objects.push(mutex),
            Err(hr) => return hr,
        }
    }
    let prioritization = match priority_snap.map(|value| copy(&value, 7)).transpose() {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let new_obj = Box::new(AsfProfileObj {
        hdr: AttrHeader {
            vtbl: asf_profile_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        state: Mutex::new(AsfProfileState {
            streams: new_streams,
            mutex_objects,
            prioritization,
        }),
    });
    let new_ptr = Box::into_raw(new_obj) as *mut c_void;
    let hr = com_call_slot(this as *mut c_void, 32, new_ptr as u64, 0, 0);
    if hr < 0 {
        com_call_release(new_ptr);
        return hr;
    }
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
        full[43] = mutual_exclusion::create as *const () as usize;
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
    file_id: Guid,
    stats: header::Stats,
    properties: std::collections::HashMap<u16, Arc<OwnedCom>>,
    header_info: Option<AsfHeaderInfo>,
    raw_header: Vec<u8>,
    pending: Option<header_input::Pending>,
    parsing: bool,
    index: Option<Arc<temporal::Encoded>>,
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
    let bytes = match sink_io::read_buffer_prefix(p_i_start_of_content, crate::misc::wmasf::ASF_OBJECT_HEADER_SIZE) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    match header_input::size(&bytes) {
        Ok(sz) => {
            std::ptr::write_unaligned(cb_header_size, sz as u64);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn build_profile_from_asf_info(info: &AsfHeaderInfo) -> Result<Arc<OwnedCom>, HRESULT> {
    let prof = OwnedCom::from_raw(alloc_asf_profile()).ok_or(E_OUTOFMEMORY)?;
    let mut mask = 0u128;
    for s in &info.streams {
        if !(1..=127).contains(&s.stream_number) || mask & (1u128 << s.stream_number) != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        mask |= 1u128 << s.stream_number;
        let mt = receive_com(|out| MFCreateMediaType(out))?;
        if s.stream_type == ASF_AUDIO_MEDIA {
            check_hr(MFInitMediaTypeFromWaveFormatEx(
                mt.as_ptr(), s.type_specific_data.as_ptr(), s.type_specific_data.len() as u32,
            ))?;
        } else if s.stream_type == ASF_VIDEO_MEDIA {
            formats::init_video(mt.as_ptr(), &s.type_specific_data)?;
        } else {
            check_hr(media_type_set_guid(mt.as_ptr(), &MF_MT_MAJOR_TYPE, &s.stream_type))?;
        }
        let config = OwnedCom::from_raw(alloc_asf_stream_config(mt.as_ptr(), s.stream_number)?)
            .ok_or(E_OUTOFMEMORY)?;
        check_hr(com_call_slot(prof.as_ptr(), 36, config.as_ptr() as u64, 0, 0))?;
    }
    Ok(prof)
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
    header_input::parse(obj, p_ibuffer, cb_offset_within_header).unwrap_or_else(|hr| hr)
}

unsafe fn serialize_content_info_header(obj: &AsfContentInfoObj) -> Result<Vec<u8>, HRESULT> {
    let (profile, id, size, stats, index) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.header_info.is_some() && !st.raw_header.is_empty() {
            return Ok(st.raw_header.clone());
        }
        (st.profile.clone().ok_or(MF_E_INVALIDREQUEST)?, st.file_id, st.packet_size, st.stats, st.index.clone())
    };
    let (mut bytes, data) = formats::header_from_profile(profile.as_ptr(), id, size, stats)?;
    if let Some(index) = index {
        index.add_parameters(&mut bytes)?;
    }
    if bytes.len() > header::MAX_HEADER {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    bytes.extend_from_slice(&data);
    Ok(bytes)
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
    let bytes = match serialize_content_info_header(obj) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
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
    // GetProfile returns a clone. Never publish the original on a failed Clone.
    match receive_com(|out| com_call_slot(prof.as_ptr(), 48, out as u64, 0, 0)) {
        Ok(copy) => {
            pp_profile.write_unaligned(copy.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ci_set_profile(this: usize, p_profile: *mut c_void) -> HRESULT {
    if p_profile.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ci_ref(this) else {
        return E_INVALIDARG;
    };
    let retained = match receive_com(|out| com_call_slot(p_profile, 48, out as u64, 0, 0)) {
        Ok(copy) => OwnedCom::from_raw(copy.into_raw()),
        Err(hr) => return hr,
    };
    let id = Guid::from_bytes(crate::misc::new_guid());
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.parsing { return MF_E_NOTACCEPTING; }
        st.raw_header.clear();
        st.header_info = None;
        st.index = None;
        st.stats = header::Stats::default();
        // A new profile begins a new file. Prevent an index prepared for the
        // previous stream layout from being attached to this configuration.
        st.file_id = id;
        (std::mem::replace(&mut st.profile, retained), st.pending.take())
    };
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
    presentation_descriptor_from_profile(prof.as_ptr(), pp_ipd)
}

// wmcontainer.h: the profile holds numbered streams with one media type each.
// Use the public interfaces throughout, including for guest-supplied profiles.
pub(crate) unsafe fn presentation_descriptor_from_profile(
    profile: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if profile.is_null() || out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut count = 0u32;
    let hr = com_call_slot(profile, 33, (&mut count as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if count > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mut descriptors = Vec::with_capacity(count as usize);
    let mut ids = [false; 128];
    for index in 0..count {
        let mut number = 0u16;
        let config = match receive_com(|ptr| {
            com_call_slot(profile, 34, index as u64, (&mut number as *mut u16) as u64, ptr as u64)
        }) {
            Ok(config) => config,
            Err(hr) => return hr,
        };
        if !(1..=127).contains(&number) || ids[number as usize] {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        ids[number as usize] = true;
        match descriptor_from_config(number, config.as_ptr()) {
            Ok(stream) => descriptors.push(stream),
            Err(hr) => return hr,
        }
    }
    let ptrs: Vec<_> = descriptors.iter().map(crate::com::ComPtr::as_ptr).collect();
    MFCreatePresentationDescriptor(count, ptrs.as_ptr(), out)
}

unsafe fn descriptor_from_config(
    number: u16,
    config: *mut c_void,
) -> Result<crate::com::ComPtr, HRESULT> {
    let mt = receive_com(|ptr| com_call_slot(config, 36, ptr as u64, 0, 0))?;
    let sd = receive_com(|ptr| MFCreateStreamDescriptor(number as u32, 1, &mt.as_ptr(), ptr))?;
    let handler = receive_com(|ptr| com_call_slot(sd.as_ptr(), 34, ptr as u64, 0, 0))?;
    check_hr(com_call_slot(handler.as_ptr(), 6, mt.as_usize() as u64, 0, 0))?;
    Ok(sd)
}

unsafe extern "win64" fn ci_get_encoding_config_prop_store(
    this: usize,
    stream: u16,
    out: *mut *mut c_void,
) -> HRESULT {
    const STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(obj) = ci_ref(this) else { return E_INVALIDARG };
    if stream > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    // File settings use stream zero. Other stores retain independent values
    // before and after SetProfile, as used by the ASF encoder activations.
    let store = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.properties.get(&stream).cloned()
    };
    let store = if let Some(store) = store {
        store
    } else {
        let fresh = match receive_com(|p| crate::misc::propsys::PSCreateMemoryPropertyStore(
            (&STORE as *const Guid).cast(), p
        )) {
            Ok(ptr) => OwnedCom::from_raw(ptr.into_raw()).unwrap(),
            Err(hr) => return hr,
        };
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.properties.entry(stream).or_insert_with(|| fresh.clone()).clone()
    };
    out.write_unaligned(store.clone_raw());
    S_OK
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
    layout: framing::Layout,
    decoder: packet::Decoder,
    pending_bytes: Vec<u8>,
    ready_samples: VecDeque<packet::Frame>,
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
    let layout = match framing::Layout::load(p_content_info, false) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    st.layout = layout;
    // IMFASFSplitter::SelectStreams defaults to no selected streams.
    st.selected_streams.clear();
    st.decoder.clear();
    st.last_send_time_ms = 0;
    st.pending_bytes.clear();
    st.ready_samples.clear();
    S_OK
}

unsafe extern "win64" fn spl_set_flags(this: usize, dw_flags: u32) -> HRESULT {
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    if dw_flags & !3 != 0 {
        return E_INVALIDARG;
    }
    if dw_flags != 0 {
        log::warn!("IMFASFSplitter::SetFlags: reverse or protected mode {dw_flags:#x} unavailable");
        return crate::misc::mferror::MF_E_UNSUPPORTED_REPRESENTATION;
    }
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
        return E_INVALIDARG;
    }
    if w_num_streams > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mut selected = Vec::with_capacity(w_num_streams as usize);
    for i in 0..w_num_streams as usize {
        selected.push(std::ptr::read_unaligned(pw_stream_numbers.add(i)));
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    let mut mask = 0u128;
    for &num in &selected {
        if !st.layout.contains(num) || mask & (1u128 << num) != 0 {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        mask |= 1u128 << num;
    }
    st.selected_streams = selected;
    st.decoder.clear();
    let selected = st.selected_streams.clone();
    st.ready_samples.retain(|frame| selected.contains(&frame.stamp.stream));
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
    let start = cb_buffer_offset as usize;
    let end = if cb_length == 0 { bytes.len() } else { start + cb_length as usize };
    let Some(mut data) = bytes.get(start..end) else { return E_INVALIDARG };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let st = &mut *guard;
    if !st.initialized {
        return MF_E_NOT_INITIALIZED;
    }
    if !st.ready_samples.is_empty() {
        return MF_E_NOTACCEPTING;
    }
    let size = st.layout.packet_size;
    let mut samples = VecDeque::new();
    let mut last = st.last_send_time_ms;
    while !data.is_empty() {
        let take = (size - st.pending_bytes.len()).min(data.len());
        st.pending_bytes.extend_from_slice(&data[..take]);
        data = &data[take..];
        if st.pending_bytes.len() == size {
            let result = st.decoder.decode(&st.pending_bytes, &st.selected_streams);
            st.pending_bytes.clear();
            match result {
                Ok((send, frames)) => {
                    last = send;
                    samples.extend(frames);
                }
                Err(hr) => return hr,
            }
        }
    }
    st.ready_samples = samples;
    st.last_send_time_ms = last;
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
    let (frame, more, preroll) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized {
            return MF_E_NOT_INITIALIZED;
        }
        (st.ready_samples.pop_front(), !st.ready_samples.is_empty(), st.layout.preroll_ms)
    };
    let Some(frame) = frame else { return S_OK };
    let sample = match framing::frame_sample(&frame, preroll) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    pdw_status_flags.write_unaligned(if more { ASF_STATUSFLAGS_INCOMPLETE } else { 0 });
    pw_stream_number.write_unaligned(frame.stamp.stream);
    pp_isample.write_unaligned(sample.into_raw());
    S_OK
}

unsafe extern "win64" fn spl_flush(this: usize) -> HRESULT {
    let Some(obj) = spl_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.pending_bytes.clear();
    st.ready_samples.clear();
    st.decoder.clear();
    st.last_send_time_ms = 0;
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
    content: Option<Arc<OwnedCom>>,
    previous_index: std::sync::Weak<temporal::Encoded>,
    layout: framing::Layout,
    encoder: framing::Encoder,
    times: [Option<u32>;128],
    packets: VecDeque<Vec<u8>>,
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
    // End has to commit file statistics to the very same content object.
    let Some(ci) = framing::native_info(p_content_info) else {
        log::warn!("IMFASFMultiplexer::Initialize: external ASF statistics storage unavailable");
        return crate::misc::mferror::MF_E_UNSUPPORTED_REPRESENTATION;
    };
    let layout = match framing::Layout::load(p_content_info, true) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let content = OwnedCom::retain(p_content_info);
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.packets.is_empty() { return MF_E_FLUSH_NEEDED; }
        let state = ci.state.lock().unwrap_or_else(|e| e.into_inner());
        if Some(state.file_id) != layout.file_id || state.parsing {
            return MF_E_NOTACCEPTING;
        }
        st.previous_index = state.index.as_ref().map(Arc::downgrade).unwrap_or_default();
        st.layout = layout;
        st.encoder = framing::Encoder::new();
        st.times = [None;128];
        st.initialized = true;
        st.packets.clear();
        std::mem::replace(&mut st.content, content)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn mux_set_flags(this: usize, dw_flags: u32) -> HRESULT {
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    if dw_flags & !MFASFMULTIPLEXER_AUTOADJUST_BITRATE != 0 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags = dw_flags;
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
    let (owner, before) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized { return MF_E_NOT_INITIALIZED; }
        if !st.layout.contains(w_stream_number) { return MF_E_INVALIDSTREAMNUMBER; }
        if !st.packets.is_empty() { return MF_E_NOTACCEPTING; }
        let Some(content) = st.content.clone() else { return MF_E_NOT_INITIALIZED };
        (content, st.encoder.stats.packets)
    };
    let sample = match framing::Input::read(p_isample, hns_timestamp_adjust) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut guard = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let st = &mut *guard;
    if !st.initialized { return MF_E_NOT_INITIALIZED; }
    // A foreign sample can call End or reinitialize the mux while we read
    // its attributes. Never enqueue bytes against a different profile.
    if !st.packets.is_empty() || before != st.encoder.stats.packets
        || !st.content.as_ref().is_some_and(|p| Arc::ptr_eq(p, &owner))
    {
        return MF_E_NOTACCEPTING;
    }
    let id = w_stream_number as usize;
    let timestamp = (sample.timestamp.max(0) as u64 / 10_000).min(u32::MAX as u64) as u32;
    if st.times.iter().enumerate().any(|(i, value)| {
        i != id && value.is_some_and(|t| t.abs_diff(timestamp) > st.sync_tolerance_ms)
    }) {
        return MF_E_NOTACCEPTING;
    }
    let mut candidate = st.encoder.clone();
    let packets = match candidate.packetize(&st.layout, w_stream_number, &sample) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if st.layout.max_bitrate != 0 && candidate.stats.max_bitrate > st.layout.max_bitrate &&
        st.flags & MFASFMULTIPLEXER_AUTOADJUST_BITRATE == 0 {
        return 0xc00d_4651u32 as HRESULT; // MF_E_BANDWIDTH_OVERRUN
    }
    st.times[id] = Some(timestamp);
    st.encoder = candidate;
    st.packets.extend(packets);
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
    let (pkt, more, time) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized {
            return MF_E_NOT_INITIALIZED;
        }
        let Some(pkt) = st.packets.pop_front() else { return S_OK };
        (pkt, !st.packets.is_empty(), i64::from(st.encoder.last_send.unwrap_or(0)) * 10_000)
    };
    let sample = match framing::sample(&pkt, time) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    pdw_status_flags.write_unaligned(if more { ASF_STATUSFLAGS_INCOMPLETE } else { 0 });
    pp_ipacket.write_unaligned(sample.into_raw());
    S_OK
}

unsafe extern "win64" fn mux_flush(this: usize) -> HRESULT {
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized { return MF_E_NOT_INITIALIZED; }
    // Flush makes partially built packets available. This writer emits
    // complete packets immediately, so every queued packet stays readable.
    S_OK
}

unsafe extern "win64" fn mux_end(this: usize, p_content_info: *mut c_void) -> HRESULT {
    if p_content_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let info = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized { return MF_E_NOT_INITIALIZED; }
        if st.content.as_ref().map(|c| c.as_ptr()) != Some(p_content_info) {
            return E_INVALIDARG;
        }
        if !st.packets.is_empty() { return MF_E_FLUSH_NEEDED; }
        let Some(ci) = framing::native_info(p_content_info) else { return E_INVALIDARG };
        let mut state = ci.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.layout.file_id != Some(state.file_id) || state.parsing {
            return MF_E_INVALIDREQUEST;
        }
        // CommitIndex can precede End. Preserve the matching index for this
        // packet sequence, never a stale one left by a prior use of the profile.
        if let Some(index) = &state.index {
            if st.previous_index.ptr_eq(&Arc::downgrade(index)) {
                state.index = None;
            } else if state.stats.packets != st.encoder.stats.packets {
                return MF_E_INVALIDREQUEST;
            }
        }
        state.raw_header.clear();
        state.header_info = None;
        state.stats = st.encoder.stats;
        st.initialized = false;
        st.content.take()
    };
    drop(info);
    S_OK
}

unsafe extern "win64" fn mux_get_statistics(
    this: usize,
    w_stream_number: u16,
    p_mux_stats: *mut u32,
) -> HRESULT {
    if p_mux_stats.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mux_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.layout.contains(w_stream_number) { return MF_E_INVALIDSTREAMNUMBER; }
    // Only accepted samples contribute. No frame is silently dropped.
    p_mux_stats.write_unaligned(st.encoder.frames[w_stream_number as usize]);
    p_mux_stats.add(1).write_unaligned(0);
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

#[repr(C)]
struct AsfIndexerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<indexer::State>,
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

fn asf_indexer_vtable() -> &'static [usize; 16] {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            idx_qi as *const () as usize,
            idx_add_ref as *const () as usize,
            idx_release as *const () as usize,
            indexer::idx_set_flags as *const () as usize,
            indexer::idx_get_flags as *const () as usize,
            indexer::idx_initialize as *const () as usize,
            indexer::idx_get_index_position as *const () as usize,
            indexer::idx_set_index_byte_streams as *const () as usize,
            indexer::idx_get_index_byte_stream_count as *const () as usize,
            indexer::idx_get_index_status as *const () as usize,
            indexer::idx_set_index_status as *const () as usize,
            indexer::idx_get_seek_position_for_value as *const () as usize,
            indexer::idx_generate_index_entries as *const () as usize,
            indexer::idx_commit_index as *const () as usize,
            indexer::idx_get_index_write_space as *const () as usize,
            indexer::idx_get_completed_index as *const () as usize,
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
    busy: bool,
    streaming: bool,
    profile_dirty: bool,
    writer: Option<sink_writer::Writer>,
    content: Option<Arc<OwnedCom>>,
    parsing: Option<Arc<OwnedCom>>,
    bytestream: Option<Arc<OwnedCom>>,
    event_queue: Arc<OwnedCom>,
    clock: sink_io::ClockSlot,
    streams: Vec<AsfSinkStream>,
}

#[repr(C)]
struct AsfMediaSinkObj {
    vtbl_sink: *const usize,       // offset 0: IMFFinalizableMediaSink / IMFMediaSink
    vtbl_events: *const usize,     // offset 8: IMFMediaEventGenerator
    vtbl_clock_sink: *const usize, // offset 16: IMFClockStateSink
    vtbl_info: *const usize,       // offset 24: IMFASFContentInfo
    refs: AtomicU32,
    state: Mutex<AsfSinkState>,
}

const ASF_SINK_OFF_INFO: usize = std::mem::offset_of!(AsfMediaSinkObj, vtbl_info);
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
    queue: Arc<OwnedCom>,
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
    } else if iid == IID_IMFASFContentInfo {
        base + ASF_SINK_OFF_INFO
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
    if !(1..=127).contains(&dw_stream_sink_id) {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let _claim = match sink_writer::Claim::enter(obj, true) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let stream = match sink_info::make_stream(dw_stream_sink_id as u16, p_mt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.streams.iter().any(|s| s.id == dw_stream_sink_id) {
            return MF_E_STREAMSINK_EXISTS;
        }
        st.streams.push(stream);
        st.profile_dirty = true;
    }
    if !pp_stream_sink.is_null() {
        return asf_sink_get_stream_sink_by_id(this, dw_stream_sink_id, pp_stream_sink);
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
    let _claim = match sink_writer::Claim::enter(obj, true) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = st.streams.iter().position(|s| s.id == dw_stream_sink_id);
        idx.map(|index| {
            st.profile_dirty = true;
            st.streams.remove(index)
        })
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
    let (id, queue) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown { return MF_E_SHUTDOWN; }
        match st.streams.get(dw_index as usize) {
            Some(s) => (s.id, s.stream_event_queue.clone()),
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
        queue,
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
    let queue = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown { return MF_E_SHUTDOWN; }
        match st.streams.iter().find(|s| s.id == dw_id) {
            Some(s) => s.stream_event_queue.clone(),
            None => return MF_E_INVALIDSTREAMNUMBER,
        }
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let ss = Box::new(AsfStreamSinkObj {
        vtbl_stream: asf_stream_sink_vtable().as_ptr(),
        vtbl_type_handler: asf_type_handler_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        parent_sink: this,
        stream_id: dw_id,
        queue,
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
    sink_io::replace_clock(&obj.state, this + ASF_SINK_OFF_CLOCK, p_clock, |st| {
        (!st.shutdown).then_some(&mut st.clock)
    })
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
        st.clock.current.clone()
    };
    let Some(clk) = clk else {
        return MF_E_NO_CLOCK;
    };
    com_call_add_ref(clk.as_ptr());
    std::ptr::write_unaligned(pp_clock, clk.as_ptr());
    S_OK
}

unsafe extern "win64" fn asf_sink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, old_clock, streams, resources) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown { return MF_E_SHUTDOWN; }
        if st.busy || st.clock.changing { return MF_E_NOTACCEPTING; }
        st.shutdown = true;
        let resources = (st.writer.take(), st.bytestream.take(), st.content.take(), st.parsing.take());
        (st.event_queue.clone(), st.clock.current.take(), std::mem::take(&mut st.streams), resources)
    };
    let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
    for stream in streams {
        let _ = com_call_slot(stream.stream_event_queue.as_ptr(), 9, 0, 0, 0);
    }
    drop(resources);
    if let Some(clk) = old_clock {
        let _ = com_call_slot(clk.as_ptr(), 12, (this + ASF_SINK_OFF_CLOCK) as u64, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn asf_sink_begin_finalize(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    sink_writer::begin(this, p_callback, punk_state).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn asf_sink_end_finalize(
    this: usize,
    p_result: *mut c_void,
) -> HRESULT {
    sink_io::end_finalize(this, p_result)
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
        let send = |kind: u32| {
            com_call_slot_raw(eq.as_ptr(), 7,
                &[kind as u64, &GUID_NULL as *const Guid as u64, S_OK as u64, 0])
                .map(|value| value as HRESULT).unwrap_or(E_FAIL)
        };
        let hr = send(met);
        if hr < 0 { return hr; }
        if met == ME_STREAM_SINK_STARTED {
            let hr = send(crate::misc::mf::ME_STREAM_SINK_REQUEST_SAMPLE);
            if hr < 0 { return hr; }
        }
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

unsafe extern "win64" fn asf_clk_on_set_rate(this: usize, _systime: i64, rate: f32) -> HRESULT {
    let Some(obj) = asf_sink_from_offset(this, ASF_SINK_OFF_CLOCK) else { return E_INVALIDARG };
    if !rate.is_finite() { return E_INVALIDARG; }
    // Rateless archives consume at the producer's speed. Rate changes
    // complete synchronously without rescaling already timestamped samples.
    asf_broadcast_stream_event(obj, sink_io::RATE_CHANGED)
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

// A stream survives removal through the guest reference to its secondary
// interface, but its numeric identifier may have been re-used. Compare the
// event queue identity and distinguish explicit removal from parent shutdown.
unsafe fn asf_stream_type(ss: &AsfStreamSinkObj) -> Result<Option<Arc<OwnedCom>>, HRESULT> {
    let parent = asf_sink_from_offset(ss.parent_sink, 0).ok_or(MF_E_STREAMSINK_REMOVED)?;
    let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return Err(MF_E_SHUTDOWN);
    }
    st.streams.iter()
        .find(|s| Arc::ptr_eq(&s.stream_event_queue, &ss.queue))
        .map(|s| s.media_type.clone())
        .ok_or(MF_E_STREAMSINK_REMOVED)
}

unsafe fn asf_ss_lookup_eq(ss: &AsfStreamSinkObj) -> Result<Arc<OwnedCom>, HRESULT> {
    asf_stream_type(ss)?;
    Ok(ss.queue.clone())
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
    if let Err(hr) = asf_stream_type(ss) { return hr; }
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
    if let Err(hr) = asf_stream_type(ss) { return hr; }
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
    if let Err(hr) = asf_stream_type(ss) { return hr; }
    ss.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_handler, (this + ASF_STREAM_OFF_TH) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn asf_ss_process_sample(this: usize, p_sample: *mut c_void) -> HRESULT {
    if p_sample.is_null() { return E_POINTER; }
    let Some(ss) = asf_stream_from_offset(this, 0) else { return E_INVALIDARG };
    sink_writer::process(ss, p_sample)
}
unsafe extern "win64" fn asf_ss_place_marker(
    this: usize,
    marker_type: u32,
    _marker_val: *const u8,
    context: *const u8,
) -> HRESULT {
    if marker_type > 3 { return E_INVALIDARG; }
    let Some(ss) = asf_stream_from_offset(this, 0) else { return E_INVALIDARG };
    let Some(parent) = asf_sink_from_offset(ss.parent_sink, 0) else { return MF_E_STREAMSINK_REMOVED };
    // The marker callback may immediately begin finalization. Release the
    // writer reservation before making the event visible to its listener.
    if let Err(hr) = sink_writer::Claim::enter(parent, false) {
        return hr;
    }
    asf_ss_queue_event(this, crate::misc::mf::ME_STREAM_SINK_MARKER, &GUID_NULL, S_OK, context)
}
unsafe extern "win64" fn asf_ss_flush(this: usize) -> HRESULT {
    let Some(ss) = asf_stream_from_offset(this, 0) else { return E_INVALIDARG };
    sink_writer::flush(ss).map_or_else(|hr| hr, |_| S_OK)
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
    let Some(ss) = asf_stream_from_offset(this, ASF_STREAM_OFF_TH) else { return E_INVALIDARG };
    if let Err(hr) = asf_ss_lookup_eq(ss) { return hr; }
    formats::spec(ss.stream_id as u16, p_mt).map_or_else(|hr| hr, |_| S_OK)
}
unsafe extern "win64" fn asf_th_get_count(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(ss) = asf_stream_from_offset(this, ASF_STREAM_OFF_TH) else {
        return E_INVALIDARG;
    };
    let has = match asf_stream_type(ss) {
        Ok(mt) => mt.is_some(),
        Err(hr) => return hr,
    };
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
    let _claim = match sink_writer::Claim::enter(parent, true) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let cloned = match media_type_clone(p_mt) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if let Err(hr) = formats::spec(ss.stream_id as u16, cloned.as_ptr()) { return hr; }
    let old = {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stream) = st.streams.iter_mut().find(|s| Arc::ptr_eq(&s.stream_event_queue, &ss.queue)) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        let old = stream.media_type.replace(cloned);
        st.profile_dirty = true;
        old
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
    let mt = match asf_stream_type(ss) {
        Ok(Some(mt)) => mt,
        Ok(None) => return MF_E_NOT_INITIALIZED,
        Err(hr) => return hr,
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
    let mt = match asf_stream_type(ss) {
        Ok(Some(mt)) => mt,
        Ok(None) => return MF_E_NOT_INITIALIZED,
        Err(hr) => return hr,
    };
    let Some(major) = media_type_get_guid(mt.as_ptr(), &MF_MT_MAJOR_TYPE) else {
        return MF_E_INVALIDMEDIATYPE;
    };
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
// ASF media source class factory
// ============================================================================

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
    crate::misc::mf::source_resolver::create_handler(open_asf_stream, source::MAX_SCAN, pp_handler)
}

pub unsafe extern "win64" fn MFCreateASFMediaSink(
    stream: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    create_configured_sink(stream, std::ptr::null_mut(), false, out)
}

pub(super) unsafe extern "win64" fn MFCreateASFStreamingMediaSink(
    stream: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    create_configured_sink(stream, std::ptr::null_mut(), true, out)
}

pub(super) unsafe fn validate_sink_profile(info: *mut c_void) -> HRESULT {
    sink_info::validate(info).map_or_else(|hr| hr, |_| S_OK)
}

pub(super) unsafe fn create_configured_sink(
    stream: *mut c_void,
    info: *mut c_void,
    streaming: bool,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if stream.is_null() { return E_POINTER; }
    let mut caps = 0u32;
    let hr = com_call_slot(stream, 3, (&mut caps as *mut u32) as u64, 0, 0);
    if hr < 0 { return hr; }
    if caps & MFBYTESTREAM_IS_WRITABLE == 0 { return E_INVALIDARG; }
    if !streaming && caps & 4 == 0 {
        log::warn!("MFCreateASFMediaSink: finalization requires a seekable byte stream");
        return crate::misc::mferror::MF_E_UNSUPPORTED_REPRESENTATION;
    }
    let (content, streams) = match sink_info::create(info) {
        Ok(parts) => parts,
        Err(hr) => return hr,
    };
    let eq = match receive_com(|p| MFCreateEventQueue(p)) {
        Ok(eq) => eq,
        Err(hr) => return hr,
    };
    let obj = Box::new(AsfMediaSinkObj {
        vtbl_sink: asf_media_sink_vtable().as_ptr(),
        vtbl_events: asf_events_vtable().as_ptr(),
        vtbl_clock_sink: asf_clock_sink_vtable().as_ptr(),
        vtbl_info: sink_info::table(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsfSinkState {
            shutdown: false,
            finalized: false,
            busy: false,
            streaming,
            profile_dirty: false,
            writer: None,
            content: Some(content),
            parsing: None,
            bytestream: OwnedCom::retain(stream),
            event_queue: OwnedCom::from_raw(eq.into_raw()).unwrap(),
            clock: sink_io::ClockSlot::default(),
            streams,
        }),
    });
    out.write_unaligned(Box::into_raw(obj).cast());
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
            file_id: Guid::from_bytes(crate::misc::new_guid()),
            stats: header::Stats::default(),
            properties: std::collections::HashMap::new(),
            header_info: None,
            raw_header: Vec::new(),
            pending: None,
            parsing: false,
            index: None,
            profile: None,
            packet_size: packet::DEFAULT_SIZE as u32,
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
    if sd_count > 127 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let prof = alloc_asf_profile();
    let mut ids = [false; 128];
    for i in 0..sd_count {
        if let Err(hr) = add_descriptor_to_profile(prof, p_ipd, i, &mut ids) {
            com_call_release(prof);
            return hr;
        }
    }
    pp_i_profile.write_unaligned(prof);
    S_OK
}

unsafe fn add_descriptor_to_profile(
    profile: *mut c_void,
    pd: *mut c_void,
    index: u32,
    ids: &mut [bool; 128],
) -> Result<(), HRESULT> {
    let mut selected: BOOL = FALSE;
    let sd = receive_com(|ptr| {
        com_call_slot(pd, 34, index as u64, (&mut selected as *mut BOOL) as u64, ptr as u64)
    })?;
    let mut id = 0u32;
    check_hr(com_call_slot(sd.as_ptr(), 33, (&mut id as *mut u32) as u64, 0, 0))?;
    // ASF uses a non-zero seven-bit stream number. Clamping would silently
    // replace a previous stream when two identifiers map to the same value.
    if !(1..=127).contains(&id) || ids[id as usize] {
        return Err(MF_E_INVALIDSTREAMNUMBER);
    }
    ids[id as usize] = true;
    let handler = receive_com(|ptr| com_call_slot(sd.as_ptr(), 34, ptr as u64, 0, 0))?;
    let mt = match receive_com(|ptr| com_call_slot(handler.as_ptr(), 7, ptr as u64, 0, 0)) {
        Err(MF_E_NOT_INITIALIZED) => {
            receive_com(|ptr| com_call_slot(handler.as_ptr(), 5, 0, ptr as u64, 0))?
        }
        result => result?,
    };
    let config = alloc_asf_stream_config(mt.as_ptr(), id as u16)?;
    let hr = com_call_slot(profile, 36, config as u64, 0, 0);
    com_call_release(config);
    check_hr(hr)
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
            layout: framing::Layout::empty(),
            decoder: packet::Decoder::default(),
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
            content: None,
            previous_index: std::sync::Weak::new(),
            layout: framing::Layout::empty(),
            encoder: framing::Encoder::new(),
            times: [None;128],
            packets: VecDeque::new(),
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
        state: Mutex::new(indexer::State::default()),
    });
    std::ptr::write_unaligned(pp_i_indexer, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    mod packet_io;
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
            // The fixed prefix only identifies the container. A resolvable
            // source also needs the stream properties and packet index.
            assert_eq!(max_bytes, source::MAX_SCAN);
            assert!(max_bytes > ASF_MIN_HEADER_SIZE as u64);

            com_call_release(bsh);
            com_call_release(cf);
        }
    }

    const WAVE: [u8; 18] = [
        1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0, 0, 0,
    ];

    unsafe fn configure_pcm(ci: *mut c_void) {
        let profile = receive_com(|out| MFCreateASFProfile(out)).unwrap();
        let media = receive_com(|out| MFCreateMediaType(out)).unwrap();
        assert_eq!(MFInitMediaTypeFromWaveFormatEx(media.as_ptr(), WAVE.as_ptr(), WAVE.len() as u32), S_OK);
        let config = receive_com(|out| {
            com_call_slot(profile.as_ptr(), 38, media.as_usize() as u64, out as u64, 0)
        }).unwrap();
        assert_eq!(com_call_slot(config.as_ptr(), 35, 1, 0, 0), S_OK);
        assert_eq!(com_call_slot(profile.as_ptr(), 36, config.as_usize() as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(ci, 7, profile.as_usize() as u64, 0, 0), S_OK);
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
            assert_eq!(MFInitMediaTypeFromWaveFormatEx(mt, WAVE.as_ptr(), WAVE.len() as u32), S_OK);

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
            configure_pcm(ci);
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
            let mut selected = u16::MAX;
            assert_eq!(com_call_slot(spl, 7, 0, (&mut selected as *mut u16) as u64, 0), S_OK);
            assert_eq!(selected, 0);
            let first = 1u16;
            assert_eq!(com_call_slot(spl, 6, (&first as *const u16) as u64, 1, 0), S_OK);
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
            assert_eq!(spl_flags, 0);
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
            assert_eq!(com_call_slot(idx, 3, 1, 0, 0), S_OK); // WRITE_NEW_INDEX
            assert_eq!(com_call_slot(idx, 5, ci as u64, 0, 0), S_OK);
            let mut descriptor = [0u8; 92];
            descriptor[16] = 1;
            descriptor[20] = 4;
            descriptor[88] = 25; // Three rows, at 0, 25 and 50 ms.
            assert_eq!(com_call_slot(idx, 10, descriptor.as_ptr() as u64, 92, 1), S_OK);
            // The indexer consumes single-packet samples from GetNextPacket,
            // never unpacked PCM returned by the splitter.
            assert_eq!(com_call_slot(idx, 12, out_sample as u64, 0, 0), MF_E_ASF_INVALIDDATA);
            assert_eq!(com_call_slot(idx, 12, pkt_sample as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(mux, 9, ci as u64, 0, 0), S_OK);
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

            // 2. CreatePresentationDescriptor clones the real parsed descriptor.
            let _platform = crate::misc::mf::tests::TestPlatform::start();
            let stream = packet_io::pcm_stream(&[1, 0, 2, 0, 3, 0, 4, 0]);
            let src_ptr = open_asf_stream(stream.as_ptr()).unwrap().into_raw();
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
            let second = receive_com(|out| com_call_slot(src_ptr, 8, out as u64, 0, 0)).unwrap();
            assert_ne!(second.as_ptr(), cloned_pd);

            // 3. Verify the IMFMediaSource slots by their distinct transitions.
            // Stopped -> Start -> Pause -> Stop is legal, Stop -> Pause is not.
            let empty = [0u8; 24];
            assert_eq!(com_call_slot(src_ptr, 9, cloned_pd as u64, 0, empty.as_ptr() as u64), S_OK);
            assert_eq!(com_call_slot(src_ptr, 11, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(src_ptr, 10, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(src_ptr, 11, 0, 0, 0), crate::misc::mferror::MF_E_INVALID_STATE_TRANSITION);
            com_call_release(cloned_pd);
            assert_eq!(com_call_slot(src_ptr, 12, 0, 0, 0), S_OK);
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
