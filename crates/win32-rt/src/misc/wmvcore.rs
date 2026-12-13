// Ported from Wine 11.23 dlls/wmvcore/ (LGPL-2.1-or-later)
//! `wmvcore.dll`: Windows Media Format SDK runtime (profiles, ASF readers/writers,
//! metadata editor, indexer, sinks, and URL/data validation).
//!
//! Provides real ref-counted COM objects:
//! - `INSSBuffer` / `INSSBuffer2` / `INSSBuffer3`
//! - `IWMProfileManager` / `IWMProfileManager2` -> `IWMProfile` / `IWMProfile2` / `IWMProfile3`,
//!   `IWMStreamConfig` + `IWMMediaProps`, `IWMMutualExclusion`
//! - `IWMReader` + `IWMReaderAdvanced`..`IWMReaderAdvanced6` + `IWMHeaderInfo3`
//! - `IWMSyncReader` / `IWMSyncReader2` + `IWMHeaderInfo3`
//! - `IWMWriter` + `IWMWriterAdvanced`..`IWMWriterAdvanced3` + `IWMHeaderInfo3`
//! - `IWMWriterFileSink`, `IWMWriterNetworkSink`, `IWMWriterPushSink`
//! - `IWMMetadataEditor` + `IWMHeaderInfo3`
//! - `IWMIndexer` / `IWMIndexer2`

mod reader;
pub(in crate::misc) use reader::create_wine_sync_reader;
mod writer;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, warn_qi_failed_once, write_guid,
    write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::wmasf::{
    parse_asf_header, parse_asf_header_size, AsfHeaderInfo, ASF_MIN_HEADER_SIZE,
};
use crate::strings::from_wide;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FALSE, HRESULT,
    S_FALSE, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// WMSDK Constants, HRESULTs, Structs & IIDs (wmsdkidl.idl / wmsbuffer.idl / nserror.h)
// ============================================================================

pub const NS_E_INVALID_INDEX: HRESULT = 0xC00D_0011u32 as HRESULT;
pub const NS_E_FILE_NOT_FOUND: HRESULT = 0xC00D_001Au32 as HRESULT;
pub const NS_E_INVALID_NAME: HRESULT = 0xC00D_001Cu32 as HRESULT;
pub const NS_E_INVALID_REQUEST: HRESULT = 0xC00D_002Bu32 as HRESULT;
pub const NS_E_INVALID_DATA: HRESULT = 0xC00D_002Fu32 as HRESULT;
pub const NS_E_NO_STREAM: HRESULT = 0xC00D_0033u32 as HRESULT;
pub const NS_E_INVALID_STREAM: HRESULT = 0xC00D_003Cu32 as HRESULT;
pub const NS_E_NOT_CONFIGURED: HRESULT = 0xC00D_0BBCu32 as HRESULT;
pub const NS_E_INVALIDPROFILE: HRESULT = 0xC00D_0BC6u32 as HRESULT;
pub const NS_E_NO_MORE_SAMPLES: HRESULT = 0xC00D_0BCFu32 as HRESULT;
pub const NS_E_SDK_BUFFERTOOSMALL: HRESULT = 0xC00D_0BD4u32 as HRESULT;
pub const ASF_E_NOTFOUND: HRESULT = 0xC00D_07F0u32 as HRESULT;

// WMT_VERSION
pub const WMT_VER_4_0: u32 = 0x0004_0000;
pub const WMT_VER_7_0: u32 = 0x0007_0000;
pub const WMT_VER_8_0: u32 = 0x0008_0000;
pub const WMT_VER_9_0: u32 = 0x0009_0000;

// WMT_STATUS
pub const WMT_OPENED: u32 = 1;
pub const WMT_EOF: u32 = 4;
pub const WMT_END_OF_STREAMING: u32 = 6;
pub const WMT_STARTED: u32 = 11;
pub const WMT_STOPPED: u32 = 12;
pub const WMT_CLOSED: u32 = 13;

// WMT_ATTR_DATATYPE
pub const WMT_TYPE_DWORD: u32 = 0;
pub const WMT_TYPE_STRING: u32 = 1;
pub const WMT_TYPE_BINARY: u32 = 2;
pub const WMT_TYPE_BOOL: u32 = 3;
pub const WMT_TYPE_QWORD: u32 = 4;
pub const WMT_TYPE_WORD: u32 = 5;
pub const WMT_TYPE_GUID: u32 = 6;

// WMT_STREAM_SELECTION
pub const WMT_OFF: u32 = 0;
pub const WMT_CLEANPOINT_ONLY: u32 = 1;
pub const WMT_ON: u32 = 2;

// WMT_STORAGE_FORMAT
pub const WMT_STORAGE_FORMAT_MP3: u32 = 0;
pub const WMT_STORAGE_FORMAT_V1: u32 = 1;

// Interface IDs (wmsdkidl.idl / wmsbuffer.idl)
pub const IID_INSSBuffer: Guid = guid("e1cd3524-03d7-11d2-9eed-006097d2d7cf");
pub const IID_INSSBuffer2: Guid = guid("4f528693-1035-43fe-b428-757561ad3a68");
pub const IID_INSSBuffer3: Guid = guid("c87ceaaf-75be-4bc4-84eb-ac2798507672");
pub const IID_IWMStatusCallback: Guid = guid("6d7cdc70-9888-11d3-8edc-00c04f6109cf");
pub const IID_IWMReaderCallback: Guid = guid("96406bd8-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMReaderCallbackAdvanced: Guid = guid("96406beb-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMStreamList: Guid = guid("96406bdd-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMMutualExclusion: Guid = guid("96406bde-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMStreamConfig: Guid = guid("96406bdc-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMProfile: Guid = guid("96406bdb-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMProfile2: Guid = guid("07e72d33-d94e-4be7-8843-60ae5ff7e5f5");
pub const IID_IWMProfile3: Guid = guid("00ef96cc-a461-4546-8bcd-c9a28f0e06f5");
pub const IID_IWMProfileManager: Guid = guid("d16679f2-6ca0-472d-8d31-2f5d55aee155");
pub const IID_IWMProfileManager2: Guid = guid("7a924e51-73c1-494d-8019-23d37ed9b89a");
pub const IID_IWMMediaProps: Guid = guid("96406bce-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMOutputMediaProps: Guid = guid("96406bd7-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMInputMediaProps: Guid = guid("96406bd5-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMMetadataEditor: Guid = guid("96406bd9-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMReader: Guid = guid("96406bd6-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMReaderAdvanced: Guid = guid("96406bea-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMReaderAdvanced2: Guid = guid("ae14a945-b90c-4d0d-9127-80d665f7d73e");
pub const IID_IWMReaderAdvanced3: Guid = guid("5dc0674b-f04b-4a4e-9f2a-b1afde2c8100");
pub const IID_IWMReaderAdvanced4: Guid = guid("945a76a2-12ae-4d48-bd3c-cd1d90399b85");
pub const IID_IWMReaderAdvanced5: Guid = guid("24c44db0-55d1-49ae-a5cc-f13815e36363");
pub const IID_IWMReaderAdvanced6: Guid = guid("18a2e7f8-428f-4acd-8a00-e64639bc93de");
pub const IID_IWMSyncReader: Guid = guid("9397f121-7705-4dc9-b049-98b698188414");
pub const IID_IWMSyncReader2: Guid = guid("faed3d21-1b6b-4af7-8cb6-3e189bbc187b");
pub const IID_IWMWriterSink: Guid = guid("96406be4-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMWriter: Guid = guid("96406bd4-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMWriterAdvanced: Guid = guid("96406be3-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMWriterAdvanced2: Guid = guid("962dc1ec-c046-4db8-9cc7-26ceae500817");
pub const IID_IWMWriterAdvanced3: Guid = guid("2cd6492d-7c37-4e76-9d3b-59261183a22e");
pub const IID_IWMHeaderInfo: Guid = guid("96406bda-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMHeaderInfo2: Guid = guid("15cf9781-454e-482e-b393-85fae487a810");
pub const IID_IWMHeaderInfo3: Guid = guid("15cc68e3-27cc-4ecd-b222-3f5d02d80bd5");
pub const IID_IWMWriterFileSink: Guid = guid("96406be5-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMWriterFileSink2: Guid = guid("14282ba7-4aef-4205-8ce5-c229035a05bc");
pub const IID_IWMWriterFileSink3: Guid = guid("3fea4feb-2945-47a7-a1dd-c53a8fc4c45c");
pub const IID_IWMWriterNetworkSink: Guid = guid("96406be7-2b2b-11d3-b36b-00c04f6108ff");
pub const IID_IWMWriterPushSink: Guid = guid("dc10e6a5-072c-467d-bf57-6330a9dde12a");
pub const IID_IWMIndexer: Guid = guid("6d7cdc71-9888-11d3-8edc-00c04f6109cf");
pub const IID_IWMIndexer2: Guid = guid("b70f1e42-6255-4df0-a6b9-02b212d9e2bb");

pub const WMMEDIATYPE_VIDEO: Guid = guid("73646976-0000-0010-8000-00aa00389b71");
pub const WMMEDIATYPE_AUDIO: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
pub const WMMEDIASUBTYPE_PCM: Guid = guid("00000001-0000-0010-8000-00aa00389b71");
pub const WMMEDIASUBTYPE_WMV3: Guid = guid("33564d57-0000-0010-8000-00aa00389b71");

/// `WM_MEDIA_TYPE` (Win64 = 88 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WmMediaType {
    pub majortype: Guid,
    pub subtype: Guid,
    pub b_fixed_size_samples: BOOL,
    pub b_temporal_compression: BOOL,
    pub l_sample_size: u32,
    pub formattype: Guid,
    pub p_unk: *mut c_void,
    pub cb_format: u32,
    pub _pad: u32,
    pub pb_format: *mut u8,
}
const _: () = assert!(std::mem::size_of::<WmMediaType>() == 88);

impl Default for WmMediaType {
    fn default() -> Self {
        Self {
            majortype: Guid::ZERO,
            subtype: Guid::ZERO,
            b_fixed_size_samples: TRUE,
            b_temporal_compression: FALSE,
            l_sample_size: 0,
            formattype: Guid::ZERO,
            p_unk: std::ptr::null_mut(),
            cb_format: 0,
            _pad: 0,
            pb_format: std::ptr::null_mut(),
        }
    }
}

/// Owned representation of a `WM_MEDIA_TYPE` including its trailing format blob.
#[derive(Clone, Default)]
pub(crate) struct OwnedWmMediaType {
    pub majortype: Guid,
    pub subtype: Guid,
    pub fixed_size_samples: BOOL,
    pub temporal_compression: BOOL,
    pub sample_size: u32,
    pub formattype: Guid,
    pub format_data: Vec<u8>,
}

impl OwnedWmMediaType {
    pub(crate) fn serialize_size(&self) -> u32 {
        (std::mem::size_of::<WmMediaType>() + self.format_data.len()) as u32
    }

    pub(crate) unsafe fn write_to_guest(&self, dst: *mut WmMediaType, pcb: *mut u32) -> HRESULT {
        if pcb.is_null() {
            return E_POINTER;
        }
        let needed = self.serialize_size();
        let avail = std::ptr::read_unaligned(pcb);
        std::ptr::write_unaligned(pcb, needed);
        if dst.is_null() {
            return S_OK;
        }
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        let fmt_ptr = if self.format_data.is_empty() {
            std::ptr::null_mut()
        } else {
            (dst as *mut u8).add(std::mem::size_of::<WmMediaType>())
        };
        let mt = WmMediaType {
            majortype: self.majortype,
            subtype: self.subtype,
            b_fixed_size_samples: self.fixed_size_samples,
            b_temporal_compression: self.temporal_compression,
            l_sample_size: self.sample_size,
            formattype: self.formattype,
            p_unk: std::ptr::null_mut(),
            cb_format: self.format_data.len() as u32,
            _pad: 0,
            pb_format: fmt_ptr,
        };
        std::ptr::write_unaligned(dst, mt);
        if !self.format_data.is_empty() {
            std::ptr::copy_nonoverlapping(
                self.format_data.as_ptr(),
                fmt_ptr,
                self.format_data.len(),
            );
        }
        S_OK
    }

    pub(crate) unsafe fn read_from_guest(src: *const WmMediaType) -> Option<Self> {
        if src.is_null() {
            return None;
        }
        let mt = std::ptr::read_unaligned(src);
        let mut fmt = Vec::new();
        if mt.cb_format > 0 && !mt.pb_format.is_null() {
            let len = (mt.cb_format as usize).min(1024 * 1024);
            fmt.resize(len, 0);
            std::ptr::copy_nonoverlapping(mt.pb_format, fmt.as_mut_ptr(), len);
        }
        Some(Self {
            majortype: mt.majortype,
            subtype: mt.subtype,
            fixed_size_samples: mt.b_fixed_size_samples,
            temporal_compression: mt.b_temporal_compression,
            sample_size: mt.l_sample_size,
            formattype: mt.formattype,
            format_data: fmt,
        })
    }
}

/// Alignment-safe UTF-16 string copy into a Win32 `WCHAR` buffer with `*pcch` IN/OUT length
/// (including trailing NUL).
pub(crate) unsafe fn write_wide_out_u16(s: &str, buf: *mut u16, pcch: *mut u16) -> HRESULT {
    if pcch.is_null() {
        return E_POINTER;
    }
    let mut units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    if units.len() > u16::MAX as usize {
        units.truncate(u16::MAX as usize);
        if let Some(last) = units.last_mut() {
            *last = 0;
        }
    }
    let needed = units.len() as u16;
    let cap = std::ptr::read_unaligned(pcch);
    std::ptr::write_unaligned(pcch, needed);
    if buf.is_null() {
        return S_OK;
    }
    if cap < needed {
        return NS_E_SDK_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(
        units.as_ptr() as *const u8,
        buf as *mut u8,
        (needed as usize) * 2,
    );
    S_OK
}

pub(crate) unsafe fn write_wide_out_u32(s: &str, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    if pcch.is_null() {
        return E_POINTER;
    }
    let mut units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    if units.len() > u32::MAX as usize {
        units.truncate(u32::MAX as usize);
        if let Some(last) = units.last_mut() {
            *last = 0;
        }
    }
    let needed = units.len() as u32;
    let cap = std::ptr::read_unaligned(pcch);
    std::ptr::write_unaligned(pcch, needed);
    if buf.is_null() {
        return S_OK;
    }
    if cap < needed {
        return NS_E_SDK_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(
        units.as_ptr() as *const u8,
        buf as *mut u8,
        (needed as usize) * 2,
    );
    S_OK
}

// ============================================================================
// INSSBuffer / INSSBuffer2 / INSSBuffer3 (12 slots)
// ============================================================================

struct NssBufferInner {
    data: Mutex<NssBufferState>,
}

struct NssBufferState {
    buf: Vec<u8>,
    len: usize,
    sample_props: Vec<u8>,
    props: Vec<(Guid, Vec<u8>)>,
}

type PNssBuf = *mut ComObj<NssBufferInner>;

unsafe extern "win64" fn nss_qi(
    this: PNssBuf,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INSSBuffer, IID_INSSBuffer2, IID_INSSBuffer3])
}

unsafe extern "win64" fn nss_get_length(this: PNssBuf, pdw_len: *mut u32) -> HRESULT {
    if pdw_len.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pdw_len, st.len as u32);
    S_OK
}

unsafe extern "win64" fn nss_set_length(this: PNssBuf, dw_len: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    if (dw_len as usize) > st.buf.len() {
        return E_INVALIDARG;
    }
    st.len = dw_len as usize;
    S_OK
}

unsafe extern "win64" fn nss_get_max_length(this: PNssBuf, pdw_len: *mut u32) -> HRESULT {
    if pdw_len.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pdw_len, st.buf.len() as u32);
    S_OK
}

unsafe extern "win64" fn nss_get_buffer(this: PNssBuf, pp_buf: *mut *mut u8) -> HRESULT {
    if pp_buf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pp_buf, st.buf.as_mut_ptr());
    S_OK
}

unsafe extern "win64" fn nss_get_buffer_and_length(
    this: PNssBuf,
    pp_buf: *mut *mut u8,
    pdw_len: *mut u32,
) -> HRESULT {
    if pp_buf.is_null() || pdw_len.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pp_buf, st.buf.as_mut_ptr());
    std::ptr::write_unaligned(pdw_len, st.len as u32);
    S_OK
}

unsafe extern "win64" fn nss_get_sample_props(
    this: PNssBuf,
    size: u32,
    props: *mut u8,
) -> HRESULT {
    if this.is_null() || props.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    let n = (size as usize).min(st.sample_props.len());
    if n > 0 {
        std::ptr::copy_nonoverlapping(st.sample_props.as_ptr(), props, n);
    }
    S_OK
}

unsafe extern "win64" fn nss_set_sample_props(
    this: PNssBuf,
    size: u32,
    props: *const u8,
) -> HRESULT {
    if this.is_null() || (size > 0 && props.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = vec![0u8; size as usize];
    if size > 0 {
        std::ptr::copy_nonoverlapping(props, v.as_mut_ptr(), size as usize);
    }
    st.sample_props = v;
    S_OK
}

unsafe extern "win64" fn nss_set_property(
    this: PNssBuf,
    id: *const Guid,
    value: *const u8,
    size: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(id) else {
        return E_POINTER;
    };
    if size > 0 && value.is_null() {
        return E_INVALIDARG;
    }
    let mut v = vec![0u8; size as usize];
    if size > 0 {
        std::ptr::copy_nonoverlapping(value, v.as_mut_ptr(), size as usize);
    }
    let mut st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, existing)) = st.props.iter_mut().find(|(k, _)| *k == g) {
        *existing = v;
    } else {
        st.props.push((g, v));
    }
    S_OK
}

unsafe extern "win64" fn nss_get_property(
    this: PNssBuf,
    id: *const Guid,
    value: *mut u8,
    psize: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if psize.is_null() {
        return E_POINTER;
    }
    let Some(g) = read_guid(id) else {
        return E_POINTER;
    };
    let st = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, data)) = st.props.iter().find(|(k, _)| *k == g) else {
        return ASF_E_NOTFOUND;
    };
    let avail = std::ptr::read_unaligned(psize) as usize;
    std::ptr::write_unaligned(psize, data.len() as u32);
    if value.is_null() {
        return S_OK;
    }
    if avail < data.len() {
        return NS_E_SDK_BUFFERTOOSMALL;
    }
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), value, data.len());
    }
    S_OK
}

fn nss_buffer_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nss_qi as *const () as usize,
            com_add_ref::<NssBufferInner> as *const () as usize,
            com_release::<NssBufferInner> as *const () as usize,
            nss_get_length as *const () as usize,
            nss_set_length as *const () as usize,
            nss_get_max_length as *const () as usize,
            nss_get_buffer as *const () as usize,
            nss_get_buffer_and_length as *const () as usize,
            nss_get_sample_props as *const () as usize,
            nss_set_sample_props as *const () as usize,
            nss_set_property as *const () as usize,
            nss_get_property as *const () as usize,
        ]
    })
}

pub(crate) fn create_nss_buffer(max_len: usize) -> *mut c_void {
    ComObj::new(
        nss_buffer_vtable(),
        NssBufferInner {
            data: Mutex::new(NssBufferState {
                buf: vec![0u8; max_len],
                len: 0,
                sample_props: Vec::new(),
                props: Vec::new(),
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// Shared IWMHeaderInfo3 Backing Store (Attributes, Markers, Scripts, Codecs)
// ============================================================================

#[derive(Clone)]
pub(crate) struct WmAttrEntry {
    pub stream_num: u16,
    pub name: String,
    pub attr_type: u32,
    pub lang_index: u16,
    pub value: Vec<u8>,
}

#[derive(Clone)]
pub(crate) struct WmMarker {
    pub name: String,
    pub time_100ns: u64,
}

#[derive(Clone)]
pub(crate) struct WmScript {
    pub script_type: String,
    pub command: String,
    pub time_100ns: u64,
}

#[derive(Clone)]
pub(crate) struct WmCodecEntry {
    pub name: String,
    pub description: String,
    pub codec_type: u32,
    pub codec_info: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct HeaderInfoStore {
    pub attrs: Vec<WmAttrEntry>,
    pub markers: Vec<WmMarker>,
    pub scripts: Vec<WmScript>,
    pub codecs: Vec<WmCodecEntry>,
}

impl HeaderInfoStore {
    pub(crate) fn populate_from_asf(&mut self, info: &AsfHeaderInfo) {
        self.attrs.clear();
        self.set_qword(0, "Duration", info.play_duration_100ns);
        self.set_dword(0, "Bitrate", info.max_bitrate);
        self.set_bool(0, "Seekable", (info.flags & 0x02) != 0);
        self.set_bool(0, "Is_Protected", info.is_protected);
        self.set_bool(0, "HasAudio", info.streams.iter().any(|s| s.stream_type == crate::misc::wmasf::ASF_AUDIO_MEDIA));
        self.set_bool(0, "HasVideo", info.streams.iter().any(|s| s.stream_type == crate::misc::wmasf::ASF_VIDEO_MEDIA));
        if !info.title.is_empty() {
            self.set_string(0, "Title", &info.title);
        }
        if !info.author.is_empty() {
            self.set_string(0, "Author", &info.author);
        }
        if !info.copyright.is_empty() {
            self.set_string(0, "Copyright", &info.copyright);
        }
        if !info.description.is_empty() {
            self.set_string(0, "Description", &info.description);
        }
    }

    pub(crate) fn set_dword(&mut self, stream: u16, name: &str, v: u32) {
        self.set_raw(stream, name, WMT_TYPE_DWORD, 0, v.to_le_bytes().to_vec());
    }
    pub(crate) fn set_qword(&mut self, stream: u16, name: &str, v: u64) {
        self.set_raw(stream, name, WMT_TYPE_QWORD, 0, v.to_le_bytes().to_vec());
    }
    pub(crate) fn set_bool(&mut self, stream: u16, name: &str, v: bool) {
        let b: u32 = if v { 1 } else { 0 };
        self.set_raw(stream, name, WMT_TYPE_BOOL, 0, b.to_le_bytes().to_vec());
    }
    pub(crate) fn set_string(&mut self, stream: u16, name: &str, s: &str) {
        let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
        for u in s.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        self.set_raw(stream, name, WMT_TYPE_STRING, 0, bytes);
    }

    pub(crate) fn set_raw(
        &mut self,
        stream_num: u16,
        name: &str,
        attr_type: u32,
        lang_index: u16,
        value: Vec<u8>,
    ) {
        if let Some(entry) = self
            .attrs
            .iter_mut()
            .find(|a| a.stream_num == stream_num && a.name.eq_ignore_ascii_case(name))
        {
            entry.attr_type = attr_type;
            entry.lang_index = lang_index;
            entry.value = value;
        } else {
            self.attrs.push(WmAttrEntry {
                stream_num,
                name: name.to_string(),
                attr_type,
                lang_index,
                value,
            });
        }
    }
}

/// Generic standalone `IWMHeaderInfo3` COM object backed by a shared `Arc<Mutex<HeaderInfoStore>>`.
/// Also used as an owned tear-off / embedded interface by Reader, SyncReader, Writer, and Editor.
pub(crate) struct HeaderInfoCom {
    pub store: Arc<Mutex<HeaderInfoStore>>,
}

type PHdrInfo = *mut ComObj<HeaderInfoCom>;

unsafe extern "win64" fn hi_qi(
    this: PHdrInfo,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMHeaderInfo, IID_IWMHeaderInfo2, IID_IWMHeaderInfo3])
}

unsafe extern "win64" fn hi_get_attr_count(
    this: PHdrInfo,
    stream_num: u16,
    p_count: *mut u16,
) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let n = st.attrs.iter().filter(|a| a.stream_num == stream_num).count();
    std::ptr::write_unaligned(p_count, n.min(u16::MAX as usize) as u16);
    S_OK
}

unsafe extern "win64" fn hi_get_attr_by_index(
    this: PHdrInfo,
    index: u16,
    p_stream_num: *mut u16,
    name: *mut u16,
    p_name_len: *mut u16,
    p_type: *mut u32,
    value: *mut u8,
    p_len: *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_stream_num.is_null() || p_name_len.is_null() || p_type.is_null() || p_len.is_null() {
        return E_POINTER;
    }
    let stream = std::ptr::read_unaligned(p_stream_num);
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.attrs.iter().filter(|a| a.stream_num == stream).nth(index as usize) else {
        return ASF_E_NOTFOUND;
    };
    std::ptr::write_unaligned(p_type, entry.attr_type);
    let hr_name = write_wide_out_u16(&entry.name, name, p_name_len);
    let needed = entry.value.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(p_len);
    std::ptr::write_unaligned(p_len, needed);
    if hr_name < 0 {
        return hr_name;
    }
    if !value.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(entry.value.as_ptr(), value, needed as usize);
        }
    }
    S_OK
}

unsafe extern "win64" fn hi_get_attr_by_name(
    this: PHdrInfo,
    p_stream_num: *mut u16,
    name: *const u16,
    p_type: *mut u32,
    value: *mut u8,
    p_len: *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_stream_num.is_null() || name.is_null() || p_type.is_null() || p_len.is_null() {
        return E_POINTER;
    }
    let stream = std::ptr::read_unaligned(p_stream_num);
    let key = from_wide(name);
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st
        .attrs
        .iter()
        .find(|a| (stream == 0xFFFF || a.stream_num == stream) && a.name.eq_ignore_ascii_case(&key))
    else {
        return ASF_E_NOTFOUND;
    };
    std::ptr::write_unaligned(p_stream_num, entry.stream_num);
    std::ptr::write_unaligned(p_type, entry.attr_type);
    let needed = entry.value.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(p_len);
    std::ptr::write_unaligned(p_len, needed);
    if !value.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(entry.value.as_ptr(), value, needed as usize);
        }
    }
    S_OK
}

unsafe extern "win64" fn hi_set_attr(
    this: PHdrInfo,
    stream_num: u16,
    name: *const u16,
    attr_type: u32,
    value: *const u8,
    length: u16,
) -> HRESULT {
    if this.is_null() || name.is_null() || (length > 0 && value.is_null()) {
        return E_INVALIDARG;
    }
    let key = from_wide(name);
    let mut v = vec![0u8; length as usize];
    if length > 0 {
        std::ptr::copy_nonoverlapping(value, v.as_mut_ptr(), length as usize);
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    st.set_raw(stream_num, &key, attr_type, 0, v);
    S_OK
}

unsafe extern "win64" fn hi_get_marker_count(this: PHdrInfo, p_count: *mut u16) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_count, st.markers.len().min(u16::MAX as usize) as u16);
    S_OK
}

unsafe extern "win64" fn hi_get_marker(
    this: PHdrInfo,
    index: u16,
    name: *mut u16,
    p_name_len: *mut u16,
    p_time: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_name_len.is_null() || p_time.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = st.markers.get(index as usize) else {
        return NS_E_INVALID_INDEX;
    };
    std::ptr::write_unaligned(p_time, m.time_100ns);
    write_wide_out_u16(&m.name, name, p_name_len)
}

unsafe extern "win64" fn hi_add_marker(
    this: PHdrInfo,
    name: *const u16,
    time_100ns: u64,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    st.markers.push(WmMarker { name: from_wide(name), time_100ns });
    S_OK
}

unsafe extern "win64" fn hi_remove_marker(this: PHdrInfo, index: u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    if (index as usize) >= st.markers.len() {
        return NS_E_INVALID_INDEX;
    }
    st.markers.remove(index as usize);
    S_OK
}

unsafe extern "win64" fn hi_get_script_count(this: PHdrInfo, p_count: *mut u16) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_count, st.scripts.len().min(u16::MAX as usize) as u16);
    S_OK
}

unsafe extern "win64" fn hi_get_script(
    this: PHdrInfo,
    index: u16,
    s_type: *mut u16,
    p_type_len: *mut u16,
    cmd: *mut u16,
    p_cmd_len: *mut u16,
    p_time: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_type_len.is_null() || p_cmd_len.is_null() || p_time.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sc) = st.scripts.get(index as usize) else {
        return NS_E_INVALID_INDEX;
    };
    std::ptr::write_unaligned(p_time, sc.time_100ns);
    let hr1 = write_wide_out_u16(&sc.script_type, s_type, p_type_len);
    let hr2 = write_wide_out_u16(&sc.command, cmd, p_cmd_len);
    if hr1 < 0 {
        hr1
    } else {
        hr2
    }
}

unsafe extern "win64" fn hi_add_script(
    this: PHdrInfo,
    s_type: *const u16,
    cmd: *const u16,
    time_100ns: u64,
) -> HRESULT {
    if this.is_null() || s_type.is_null() || cmd.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    st.scripts.push(WmScript {
        script_type: from_wide(s_type),
        command: from_wide(cmd),
        time_100ns,
    });
    S_OK
}

unsafe extern "win64" fn hi_remove_script(this: PHdrInfo, index: u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    if (index as usize) >= st.scripts.len() {
        return NS_E_INVALID_INDEX;
    }
    st.scripts.remove(index as usize);
    S_OK
}

unsafe extern "win64" fn hi_get_codec_info_count(this: PHdrInfo, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_count, st.codecs.len() as u32);
    S_OK
}

unsafe extern "win64" fn hi_get_codec_info(
    this: PHdrInfo,
    index: u32,
    p_name_len: *mut u16,
    name: *mut u16,
    p_desc_len: *mut u16,
    desc: *mut u16,
    p_codec_type: *mut u32,
    p_info_cnt: *mut u16,
    codec_info: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_name_len.is_null()
        || p_desc_len.is_null()
        || p_codec_type.is_null()
        || p_info_cnt.is_null()
    {
        return E_POINTER;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.codecs.get(index as usize) else {
        return NS_E_INVALID_INDEX;
    };
    std::ptr::write_unaligned(p_codec_type, c.codec_type);
    let hr1 = write_wide_out_u16(&c.name, name, p_name_len);
    let hr2 = write_wide_out_u16(&c.description, desc, p_desc_len);
    let needed = c.codec_info.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(p_info_cnt);
    std::ptr::write_unaligned(p_info_cnt, needed);
    if hr1 < 0 {
        return hr1;
    }
    if hr2 < 0 {
        return hr2;
    }
    if !codec_info.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(c.codec_info.as_ptr(), codec_info, needed as usize);
        }
    }
    S_OK
}

unsafe extern "win64" fn hi_get_attr_count_ex(
    this: PHdrInfo,
    stream_num: u16,
    p_count: *mut u16,
) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let n = if stream_num == 0xFFFF {
        st.attrs.len()
    } else {
        st.attrs.iter().filter(|a| a.stream_num == stream_num).count()
    };
    std::ptr::write_unaligned(p_count, n.min(u16::MAX as usize) as u16);
    S_OK
}

unsafe extern "win64" fn hi_get_attr_indices(
    this: PHdrInfo,
    stream_num: u16,
    name: *const u16,
    p_lang: *const u16,
    indices: *mut u16,
    p_count: *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_count.is_null() {
        return E_POINTER;
    }
    let filter_name = if name.is_null() { None } else { Some(from_wide(name)) };
    let filter_lang = if p_lang.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(p_lang))
    };
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let mut matched = Vec::new();
    for (idx, a) in st
        .attrs
        .iter()
        .filter(|a| stream_num == 0xFFFF || a.stream_num == stream_num)
        .enumerate()
    {
        if let Some(ref k) = filter_name {
            if !a.name.eq_ignore_ascii_case(k) {
                continue;
            }
        }
        if let Some(l) = filter_lang {
            if a.lang_index != l {
                continue;
            }
        }
        matched.push(idx as u16);
    }
    let needed = matched.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(p_count);
    std::ptr::write_unaligned(p_count, needed);
    if !indices.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        for (i, &m) in matched.iter().take(needed as usize).enumerate() {
            std::ptr::write_unaligned(indices.add(i), m);
        }
    }
    S_OK
}

unsafe extern "win64" fn hi_get_attr_by_index_ex(
    this: PHdrInfo,
    stream_num: u16,
    index: u16,
    name: *mut u16,
    p_name_len: *mut u16,
    p_type: *mut u32,
    p_lang: *mut u16,
    value: *mut u8,
    p_data_len: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_name_len.is_null() || p_type.is_null() || p_lang.is_null() || p_data_len.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st
        .attrs
        .iter()
        .filter(|a| stream_num == 0xFFFF || a.stream_num == stream_num)
        .nth(index as usize)
    else {
        return ASF_E_NOTFOUND;
    };
    std::ptr::write_unaligned(p_type, entry.attr_type);
    std::ptr::write_unaligned(p_lang, entry.lang_index);
    let hr_name = write_wide_out_u16(&entry.name, name, p_name_len);
    let needed = entry.value.len() as u32;
    let avail = std::ptr::read_unaligned(p_data_len);
    std::ptr::write_unaligned(p_data_len, needed);
    if hr_name < 0 {
        return hr_name;
    }
    if !value.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(entry.value.as_ptr(), value, needed as usize);
        }
    }
    S_OK
}

unsafe extern "win64" fn hi_modify_attr(
    this: PHdrInfo,
    stream_num: u16,
    index: u16,
    attr_type: u32,
    lang_index: u16,
    value: *const u8,
    length: u32,
) -> HRESULT {
    if this.is_null() || (length > 0 && value.is_null()) {
        return E_INVALIDARG;
    }
    let mut v = vec![0u8; length as usize];
    if length > 0 {
        std::ptr::copy_nonoverlapping(value, v.as_mut_ptr(), length as usize);
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st
        .attrs
        .iter_mut()
        .filter(|a| stream_num == 0xFFFF || a.stream_num == stream_num)
        .nth(index as usize)
    else {
        return ASF_E_NOTFOUND;
    };
    entry.attr_type = attr_type;
    entry.lang_index = lang_index;
    entry.value = v;
    S_OK
}

unsafe extern "win64" fn hi_add_attr(
    this: PHdrInfo,
    stream_num: u16,
    name: *const u16,
    p_index: *mut u16,
    attr_type: u32,
    lang_index: u16,
    value: *const u8,
    length: u32,
) -> HRESULT {
    if this.is_null() || name.is_null() || (length > 0 && value.is_null()) {
        return E_INVALIDARG;
    }
    let mut v = vec![0u8; length as usize];
    if length > 0 {
        std::ptr::copy_nonoverlapping(value, v.as_mut_ptr(), length as usize);
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let idx = st.attrs.iter().filter(|a| a.stream_num == stream_num).count();
    st.attrs.push(WmAttrEntry {
        stream_num,
        name: from_wide(name),
        attr_type,
        lang_index,
        value: v,
    });
    if !p_index.is_null() {
        std::ptr::write_unaligned(p_index, idx.min(u16::MAX as usize) as u16);
    }
    S_OK
}

unsafe extern "win64" fn hi_delete_attr(this: PHdrInfo, stream_num: u16, index: u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = 0usize;
    let mut remove_pos = None;
    for (pos, a) in st.attrs.iter().enumerate() {
        if stream_num == 0xFFFF || a.stream_num == stream_num {
            if seen == index as usize {
                remove_pos = Some(pos);
                break;
            }
            seen += 1;
        }
    }
    let Some(pos) = remove_pos else {
        return ASF_E_NOTFOUND;
    };
    st.attrs.remove(pos);
    S_OK
}

unsafe extern "win64" fn hi_add_codec_info(
    this: PHdrInfo,
    name: *const u16,
    desc: *const u16,
    codec_type: u32,
    info_cnt: u16,
    codec_info: *const u8,
) -> HRESULT {
    if this.is_null() || name.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    let mut v = vec![0u8; info_cnt as usize];
    if info_cnt > 0 && !codec_info.is_null() {
        std::ptr::copy_nonoverlapping(codec_info, v.as_mut_ptr(), info_cnt as usize);
    }
    let mut st = ComObj::inner(this).store.lock().unwrap_or_else(|e| e.into_inner());
    st.codecs.push(WmCodecEntry {
        name: from_wide(name),
        description: from_wide(desc),
        codec_type,
        codec_info: v,
    });
    S_OK
}

pub(crate) fn header_info_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hi_qi as *const () as usize,
            com_add_ref::<HeaderInfoCom> as *const () as usize,
            com_release::<HeaderInfoCom> as *const () as usize,
            hi_get_attr_count as *const () as usize,
            hi_get_attr_by_index as *const () as usize,
            hi_get_attr_by_name as *const () as usize,
            hi_set_attr as *const () as usize,
            hi_get_marker_count as *const () as usize,
            hi_get_marker as *const () as usize,
            hi_add_marker as *const () as usize,
            hi_remove_marker as *const () as usize,
            hi_get_script_count as *const () as usize,
            hi_get_script as *const () as usize,
            hi_add_script as *const () as usize,
            hi_remove_script as *const () as usize,
            hi_get_codec_info_count as *const () as usize,
            hi_get_codec_info as *const () as usize,
            hi_get_attr_count_ex as *const () as usize,
            hi_get_attr_indices as *const () as usize,
            hi_get_attr_by_index_ex as *const () as usize,
            hi_modify_attr as *const () as usize,
            hi_add_attr as *const () as usize,
            hi_delete_attr as *const () as usize,
            hi_add_codec_info as *const () as usize,
        ]
    })
}

pub(crate) fn create_header_info_tearoff(store: Arc<Mutex<HeaderInfoStore>>) -> *mut c_void {
    ComObj::new(header_info_vtable(), HeaderInfoCom { store }) as *mut c_void
}

// ============================================================================
// IWMOutputMediaProps / IWMInputMediaProps (8 slots, inherit IWMMediaProps)
// ============================================================================

struct MediaPropsInner {
    is_output: bool,
    state: Mutex<MediaPropsState>,
}

struct MediaPropsState {
    media_type: OwnedWmMediaType,
    group_name: String,
    conn_name: String,
}

type PMediaProps = *mut ComObj<MediaPropsInner>;

unsafe extern "win64" fn mprops_qi(
    this: PMediaProps,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let extra = if ComObj::inner(this).is_output {
        IID_IWMOutputMediaProps
    } else {
        IID_IWMInputMediaProps
    };
    qi_helper(this, riid, ppv, &[IID_IWMMediaProps, extra])
}

unsafe extern "win64" fn mprops_get_type(this: PMediaProps, pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(pguid, st.media_type.majortype);
    S_OK
}

unsafe extern "win64" fn mprops_get_media_type(
    this: PMediaProps,
    p_type: *mut WmMediaType,
    pcb: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.media_type.write_to_guest(p_type, pcb)
}

unsafe extern "win64" fn mprops_set_media_type(
    this: PMediaProps,
    p_type: *const WmMediaType,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(mt) = OwnedWmMediaType::read_from_guest(p_type) else {
        return E_POINTER;
    };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).media_type = mt;
    S_OK
}

unsafe extern "win64" fn mprops_slot6(
    this: PMediaProps,
    name: *mut u16,
    pcch: *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    // Output: slot 6 = GetStreamGroupName; Input: slot 6 = GetConnectionName
    let s = if inner.is_output { &st.group_name } else { &st.conn_name };
    write_wide_out_u16(s, name, pcch)
}

unsafe extern "win64" fn mprops_slot7(
    this: PMediaProps,
    name: *mut u16,
    pcch: *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    // Output: slot 7 = GetConnectionName; Input: slot 7 = GetGroupName
    let s = if inner.is_output { &st.conn_name } else { &st.group_name };
    write_wide_out_u16(s, name, pcch)
}

fn media_props_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mprops_qi as *const () as usize,
            com_add_ref::<MediaPropsInner> as *const () as usize,
            com_release::<MediaPropsInner> as *const () as usize,
            mprops_get_type as *const () as usize,
            mprops_get_media_type as *const () as usize,
            mprops_set_media_type as *const () as usize,
            mprops_slot6 as *const () as usize,
            mprops_slot7 as *const () as usize,
        ]
    })
}

pub(crate) fn create_media_props(
    is_output: bool,
    media_type: OwnedWmMediaType,
    conn_name: String,
    group_name: String,
) -> *mut c_void {
    ComObj::new(
        media_props_vtable(),
        MediaPropsInner {
            is_output,
            state: Mutex::new(MediaPropsState { media_type, group_name, conn_name }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWMStreamConfig (14 slots) + secondary IWMMediaProps (6 slots)
// ============================================================================

struct StreamConfigState {
    stream_type: Guid,
    stream_num: u16,
    stream_name: String,
    conn_name: String,
    bitrate: u32,
    buffer_window: u32,
    media_type: OwnedWmMediaType,
}

#[repr(C)]
struct StreamConfigObj {
    vtbl_config: *const usize,
    vtbl_props: *const usize,
    refs: AtomicU32,
    state: Mutex<StreamConfigState>,
}

const SC_OFF_PROPS: usize = std::mem::offset_of!(StreamConfigObj, vtbl_props);

#[inline]
unsafe fn sc_from_offset<'a>(this: usize, off: usize) -> Option<&'a StreamConfigObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const StreamConfigObj))
    }
}

unsafe fn sc_qi_inner(obj: &StreamConfigObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const StreamConfigObj as usize;
    let out = if iid == IID_IUnknown || iid == IID_IWMStreamConfig {
        base
    } else if iid == IID_IWMMediaProps {
        base + SC_OFF_PROPS
    } else {
        warn_qi_failed_once("WMStreamConfig", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out as *mut c_void);
    S_OK
}

unsafe fn sc_release_inner(base_ptr: *mut StreamConfigObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn sc_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sc_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn sc_add_ref(this: usize) -> u32 {
    sc_from_offset(this, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn sc_release(this: usize) -> u32 {
    sc_release_inner(this as *mut StreamConfigObj)
}
unsafe extern "win64" fn sc_get_stream_type(this: usize, pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    write_guid(pguid, obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_type);
    S_OK
}
unsafe extern "win64" fn sc_get_stream_number(this: usize, pw: *mut u16) -> HRESULT {
    if pw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pw, obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_num);
    S_OK
}
unsafe extern "win64" fn sc_set_stream_number(this: usize, num: u16) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if num == 0 || num > 127 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_num = num;
    S_OK
}
unsafe extern "win64" fn sc_get_stream_name(
    this: usize,
    buf: *mut u16,
    pcch: *mut u16,
) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    write_wide_out_u16(&st.stream_name, buf, pcch)
}
unsafe extern "win64" fn sc_set_stream_name(this: usize, name: *const u16) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if name.is_null() {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_name = from_wide(name);
    S_OK
}
unsafe extern "win64" fn sc_get_conn_name(this: usize, buf: *mut u16, pcch: *mut u16) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    write_wide_out_u16(&st.conn_name, buf, pcch)
}
unsafe extern "win64" fn sc_set_conn_name(this: usize, name: *const u16) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if name.is_null() {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).conn_name = from_wide(name);
    S_OK
}
unsafe extern "win64" fn sc_get_bitrate(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pdw, obj.state.lock().unwrap_or_else(|e| e.into_inner()).bitrate);
    S_OK
}
unsafe extern "win64" fn sc_set_bitrate(this: usize, bitrate: u32) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).bitrate = bitrate;
    S_OK
}
unsafe extern "win64" fn sc_get_buffer_window(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        pdw,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).buffer_window,
    );
    S_OK
}
unsafe extern "win64" fn sc_set_buffer_window(this: usize, window: u32) -> HRESULT {
    let Some(obj) = sc_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).buffer_window = window;
    S_OK
}

// Secondary IWMMediaProps on StreamConfigObj
unsafe extern "win64" fn sc_props_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = sc_from_offset(this, SC_OFF_PROPS) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sc_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn sc_props_add_ref(this: usize) -> u32 {
    sc_from_offset(this, SC_OFF_PROPS).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn sc_props_release(this: usize) -> u32 {
    if this < SC_OFF_PROPS {
        return 0;
    }
    sc_release_inner((this - SC_OFF_PROPS) as *mut StreamConfigObj)
}
unsafe extern "win64" fn sc_props_get_type(this: usize, pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sc_from_offset(this, SC_OFF_PROPS) else {
        return E_INVALIDARG;
    };
    write_guid(pguid, obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_type);
    S_OK
}
unsafe extern "win64" fn sc_props_get_mt(
    this: usize,
    p_type: *mut WmMediaType,
    pcb: *mut u32,
) -> HRESULT {
    let Some(obj) = sc_from_offset(this, SC_OFF_PROPS) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .media_type
        .write_to_guest(p_type, pcb)
}
unsafe extern "win64" fn sc_props_set_mt(this: usize, p_type: *const WmMediaType) -> HRESULT {
    let Some(obj) = sc_from_offset(this, SC_OFF_PROPS) else {
        return E_INVALIDARG;
    };
    let Some(mt) = OwnedWmMediaType::read_from_guest(p_type) else {
        return E_POINTER;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.stream_type = mt.majortype;
    st.media_type = mt;
    S_OK
}

fn sc_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sc_qi as *const () as usize,
            sc_add_ref as *const () as usize,
            sc_release as *const () as usize,
            sc_get_stream_type as *const () as usize,
            sc_get_stream_number as *const () as usize,
            sc_set_stream_number as *const () as usize,
            sc_get_stream_name as *const () as usize,
            sc_set_stream_name as *const () as usize,
            sc_get_conn_name as *const () as usize,
            sc_set_conn_name as *const () as usize,
            sc_get_bitrate as *const () as usize,
            sc_set_bitrate as *const () as usize,
            sc_get_buffer_window as *const () as usize,
            sc_set_buffer_window as *const () as usize,
        ]
    })
}

fn sc_props_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sc_props_qi as *const () as usize,
            sc_props_add_ref as *const () as usize,
            sc_props_release as *const () as usize,
            sc_props_get_type as *const () as usize,
            sc_props_get_mt as *const () as usize,
            sc_props_set_mt as *const () as usize,
        ]
    })
}

fn create_stream_config(stream_type: Guid, stream_num: u16) -> *mut c_void {
    let mt = OwnedWmMediaType {
        majortype: stream_type,
        subtype: if stream_type == WMMEDIATYPE_AUDIO {
            WMMEDIASUBTYPE_PCM
        } else {
            WMMEDIASUBTYPE_WMV3
        },
        fixed_size_samples: TRUE,
        temporal_compression: FALSE,
        sample_size: 0,
        formattype: Guid::ZERO,
        format_data: Vec::new(),
    };
    let obj = Box::new(StreamConfigObj {
        vtbl_config: sc_vtable(),
        vtbl_props: sc_props_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(StreamConfigState {
            stream_type,
            stream_num,
            stream_name: format!("Stream {stream_num}"),
            conn_name: format!("Conn {stream_num}"),
            bitrate: 128_000,
            buffer_window: 3000,
            media_type: mt,
        }),
    });
    Box::into_raw(obj) as *mut c_void
}

// ============================================================================
// IWMMutualExclusion (8 slots, inherits IWMStreamList)
// ============================================================================

struct MutExInner {
    state: Mutex<(Guid, Vec<u16>)>,
}
type PMutEx = *mut ComObj<MutExInner>;

unsafe extern "win64" fn me_qi(this: PMutEx, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMStreamList, IID_IWMMutualExclusion])
}
unsafe extern "win64" fn me_get_streams(
    this: PMutEx,
    arr: *mut u16,
    p_count: *mut u16,
) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let needed = st.1.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(p_count);
    std::ptr::write_unaligned(p_count, needed);
    if !arr.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        for (i, &n) in st.1.iter().take(needed as usize).enumerate() {
            std::ptr::write_unaligned(arr.add(i), n);
        }
    }
    S_OK
}
unsafe extern "win64" fn me_add_stream(this: PMutEx, num: u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.1.contains(&num) {
        st.1.push(num);
    }
    S_OK
}
unsafe extern "win64" fn me_remove_stream(this: PMutEx, num: u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.1.retain(|&x| x != num);
    S_OK
}
unsafe extern "win64" fn me_get_type(this: PMutEx, pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_guid(pguid, ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0);
    S_OK
}
unsafe extern "win64" fn me_set_type(this: PMutEx, pguid: *const Guid) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(pguid) else {
        return E_POINTER;
    };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0 = g;
    S_OK
}

fn mutex_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            me_qi as *const () as usize,
            com_add_ref::<MutExInner> as *const () as usize,
            com_release::<MutExInner> as *const () as usize,
            me_get_streams as *const () as usize,
            me_add_stream as *const () as usize,
            me_remove_stream as *const () as usize,
            me_get_type as *const () as usize,
            me_set_type as *const () as usize,
        ]
    })
}

// ============================================================================
// IWMProfile / IWMProfile2 / IWMProfile3 (34 slots)
// ============================================================================

struct ProfileState {
    version: u32,
    profile_id: Guid,
    name: String,
    description: String,
    storage_format: u32,
    streams: Vec<Arc<ComPtr>>,
    mut_ex: Vec<Arc<ComPtr>>,
    bw_sharing: Vec<Arc<ComPtr>>,
    prioritization: Option<Arc<ComPtr>>,
}

struct ProfileInner {
    state: Mutex<ProfileState>,
}

type PProfile = *mut ComObj<ProfileInner>;

unsafe fn stream_config_number(cfg: *mut c_void) -> u16 {
    let mut num = 0u16;
    // IWMStreamConfig::GetStreamNumber is vtable slot 4
    let _ = crate::com::com_call_slot(cfg, 4, (&mut num as *mut u16) as u64, 0, 0);
    num
}

unsafe extern "win64" fn prof_qi(
    this: PProfile,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMProfile, IID_IWMProfile2, IID_IWMProfile3])
}
unsafe extern "win64" fn prof_get_version(this: PProfile, pver: *mut u32) -> HRESULT {
    if pver.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        pver,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).version,
    );
    S_OK
}
unsafe extern "win64" fn prof_get_name(this: PProfile, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    write_wide_out_u32(&st.name, buf, pcch)
}
unsafe extern "win64" fn prof_set_name(this: PProfile, name: *const u16) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name = from_wide(name);
    S_OK
}
unsafe extern "win64" fn prof_get_desc(this: PProfile, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    write_wide_out_u32(&st.description, buf, pcch)
}
unsafe extern "win64" fn prof_set_desc(this: PProfile, desc: *const u16) -> HRESULT {
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).description =
        from_wide(desc);
    S_OK
}
unsafe extern "win64" fn prof_get_stream_count(this: PProfile, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_count, st.streams.len() as u32);
    S_OK
}
unsafe extern "win64" fn prof_get_stream(
    this: PProfile,
    index: u32,
    pp_cfg: *mut *mut c_void,
) -> HRESULT {
    if pp_cfg.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_cfg);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cfg_arc = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.streams.get(index as usize) else {
            return E_INVALIDARG;
        };
        Arc::clone(p)
    };
    let ptr = cfg_arc.as_ptr();
    com_call_add_ref(ptr);
    std::ptr::write_unaligned(pp_cfg, ptr);
    S_OK
}
unsafe extern "win64" fn prof_get_stream_by_number(
    this: PProfile,
    stream_num: u16,
    pp_cfg: *mut *mut c_void,
) -> HRESULT {
    if pp_cfg.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_cfg);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let candidates: Vec<Arc<ComPtr>> = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams.iter().map(Arc::clone).collect()
    };
    for c in candidates {
        let p = c.as_ptr();
        if stream_config_number(p) == stream_num {
            com_call_add_ref(p);
            std::ptr::write_unaligned(pp_cfg, p);
            return S_OK;
        }
    }
    NS_E_NO_STREAM
}
unsafe extern "win64" fn prof_remove_stream(this: PProfile, p_cfg: *mut c_void) -> HRESULT {
    if this.is_null() || p_cfg.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.streams.iter().position(|p| p.as_ptr() == p_cfg) {
            Some(st.streams.remove(pos))
        } else {
            None
        }
    };
    if let Some(old) = removed {
        drop(old);
        S_OK
    } else {
        NS_E_NO_STREAM
    }
}
unsafe extern "win64" fn prof_remove_stream_by_number(this: PProfile, stream_num: u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let candidates: Vec<Arc<ComPtr>> = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams.iter().map(Arc::clone).collect()
    };
    for c in candidates {
        let p = c.as_ptr();
        if stream_config_number(p) == stream_num {
            return prof_remove_stream(this, p);
        }
    }
    NS_E_NO_STREAM
}
unsafe extern "win64" fn prof_add_stream(this: PProfile, p_cfg: *mut c_void) -> HRESULT {
    if this.is_null() || p_cfg.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(p_cfg).map(Arc::new) else {
        return E_INVALIDARG;
    };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).streams.push(cp);
    S_OK
}
unsafe extern "win64" fn prof_reconfig_stream(this: PProfile, p_cfg: *mut c_void) -> HRESULT {
    if this.is_null() || p_cfg.is_null() {
        return E_INVALIDARG;
    }
    let num = stream_config_number(p_cfg);
    let _ = prof_remove_stream_by_number(this, num);
    prof_add_stream(this, p_cfg)
}
unsafe extern "win64" fn prof_create_new_stream(
    this: PProfile,
    guid_type: *const Guid,
    pp_cfg: *mut *mut c_void,
) -> HRESULT {
    if pp_cfg.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_cfg);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(guid_type) else {
        return E_POINTER;
    };
    let next_num = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.streams.len() + 1).min(127) as u16
    };
    let cfg = create_stream_config(g, next_num);
    std::ptr::write_unaligned(pp_cfg, cfg);
    S_OK
}
unsafe extern "win64" fn prof_get_me_count(this: PProfile, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p_count,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).mut_ex.len() as u32,
    );
    S_OK
}
unsafe extern "win64" fn prof_get_me(
    this: PProfile,
    index: u32,
    pp_me: *mut *mut c_void,
) -> HRESULT {
    if pp_me.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_me);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let me_arc = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.mut_ex.get(index as usize) else {
            return E_INVALIDARG;
        };
        Arc::clone(p)
    };
    let ptr = me_arc.as_ptr();
    com_call_add_ref(ptr);
    std::ptr::write_unaligned(pp_me, ptr);
    S_OK
}
unsafe extern "win64" fn prof_remove_me(this: PProfile, p_me: *mut c_void) -> HRESULT {
    if this.is_null() || p_me.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.mut_ex.iter().position(|p| p.as_ptr() == p_me).map(|i| st.mut_ex.remove(i))
    };
    if let Some(old) = removed {
        drop(old);
        S_OK
    } else {
        E_INVALIDARG
    }
}
unsafe extern "win64" fn prof_add_me(this: PProfile, p_me: *mut c_void) -> HRESULT {
    if this.is_null() || p_me.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(p_me).map(Arc::new) else {
        return E_INVALIDARG;
    };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).mut_ex.push(cp);
    S_OK
}
unsafe extern "win64" fn prof_create_new_me(this: PProfile, pp_me: *mut *mut c_void) -> HRESULT {
    if pp_me.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_me);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(mutex_vtable(), MutExInner { state: Mutex::new((Guid::ZERO, Vec::new())) });
    std::ptr::write_unaligned(pp_me, obj as *mut c_void);
    S_OK
}
unsafe extern "win64" fn prof_get_profile_id(this: PProfile, pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_guid(pguid, ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).profile_id);
    S_OK
}
unsafe extern "win64" fn prof_get_storage_format(this: PProfile, pfmt: *mut u32) -> HRESULT {
    if pfmt.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        pfmt,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).storage_format,
    );
    S_OK
}
unsafe extern "win64" fn prof_set_storage_format(this: PProfile, fmt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if fmt != WMT_STORAGE_FORMAT_MP3 && fmt != WMT_STORAGE_FORMAT_V1 {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).storage_format = fmt;
    S_OK
}
unsafe extern "win64" fn prof_get_bw_count(this: PProfile, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p_count,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).bw_sharing.len() as u32,
    );
    S_OK
}
unsafe extern "win64" fn prof_get_bw(
    this: PProfile,
    index: u32,
    pp_bw: *mut *mut c_void,
) -> HRESULT {
    if pp_bw.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_bw);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let bw_arc = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.bw_sharing.get(index as usize) else {
            return E_INVALIDARG;
        };
        Arc::clone(p)
    };
    let ptr = bw_arc.as_ptr();
    com_call_add_ref(ptr);
    std::ptr::write_unaligned(pp_bw, ptr);
    S_OK
}
unsafe extern "win64" fn prof_remove_bw(this: PProfile, p_bw: *mut c_void) -> HRESULT {
    if this.is_null() || p_bw.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.bw_sharing.iter().position(|p| p.as_ptr() == p_bw).map(|i| st.bw_sharing.remove(i))
    };
    if let Some(old) = removed {
        drop(old);
        S_OK
    } else {
        E_INVALIDARG
    }
}
unsafe extern "win64" fn prof_add_bw(this: PProfile, p_bw: *mut c_void) -> HRESULT {
    if this.is_null() || p_bw.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(p_bw).map(Arc::new) else {
        return E_INVALIDARG;
    };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).bw_sharing.push(cp);
    S_OK
}
unsafe extern "win64" fn prof_create_new_bw(this: PProfile, pp_bw: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_bw);
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn prof_get_prio(this: PProfile, pp_prio: *mut *mut c_void) -> HRESULT {
    if pp_prio.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_prio);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let prio_arc = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.prioritization.clone()
    };
    let Some(prio_arc) = prio_arc else {
        return ASF_E_NOTFOUND;
    };
    let p = prio_arc.as_ptr();
    com_call_add_ref(p);
    std::ptr::write_unaligned(pp_prio, p);
    S_OK
}
unsafe extern "win64" fn prof_set_prio(this: PProfile, p_prio: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_cp = if p_prio.is_null() { None } else { ComPtr::retain(p_prio).map(Arc::new) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.prioritization, new_cp)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn prof_remove_prio(this: PProfile) -> HRESULT {
    prof_set_prio(this, std::ptr::null_mut())
}
unsafe extern "win64" fn prof_create_new_prio(
    this: PProfile,
    pp_prio: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_prio);
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn prof_get_expected_packet_count(
    this: PProfile,
    duration_100ns: u64,
    p_packets: *mut u64,
) -> HRESULT {
    if p_packets.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    // Estimate packets assuming ~3200 bytes/packet and 128 kbps baseline.
    let secs = duration_100ns / 10_000_000;
    std::ptr::write_unaligned(p_packets, secs.saturating_mul(5).max(1));
    S_OK
}

fn profile_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 34]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            prof_qi as *const () as usize,
            com_add_ref::<ProfileInner> as *const () as usize,
            com_release::<ProfileInner> as *const () as usize,
            prof_get_version as *const () as usize,
            prof_get_name as *const () as usize,
            prof_set_name as *const () as usize,
            prof_get_desc as *const () as usize,
            prof_set_desc as *const () as usize,
            prof_get_stream_count as *const () as usize,
            prof_get_stream as *const () as usize,
            prof_get_stream_by_number as *const () as usize,
            prof_remove_stream as *const () as usize,
            prof_remove_stream_by_number as *const () as usize,
            prof_add_stream as *const () as usize,
            prof_reconfig_stream as *const () as usize,
            prof_create_new_stream as *const () as usize,
            prof_get_me_count as *const () as usize,
            prof_get_me as *const () as usize,
            prof_remove_me as *const () as usize,
            prof_add_me as *const () as usize,
            prof_create_new_me as *const () as usize,
            prof_get_profile_id as *const () as usize,
            prof_get_storage_format as *const () as usize,
            prof_set_storage_format as *const () as usize,
            prof_get_bw_count as *const () as usize,
            prof_get_bw as *const () as usize,
            prof_remove_bw as *const () as usize,
            prof_add_bw as *const () as usize,
            prof_create_new_bw as *const () as usize,
            prof_get_prio as *const () as usize,
            prof_set_prio as *const () as usize,
            prof_remove_prio as *const () as usize,
            prof_create_new_prio as *const () as usize,
            prof_get_expected_packet_count as *const () as usize,
        ]
    })
}

pub(crate) fn create_profile(version: u32, name: String, desc: String) -> *mut c_void {
    let id = Guid::from_bytes(crate::misc::new_guid());
    ComObj::new(
        profile_vtable(),
        ProfileInner {
            state: Mutex::new(ProfileState {
                version,
                profile_id: id,
                name,
                description: desc,
                storage_format: WMT_STORAGE_FORMAT_V1,
                streams: Vec::new(),
                mut_ex: Vec::new(),
                bw_sharing: Vec::new(),
                prioritization: None,
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWMProfileManager / IWMProfileManager2 (11 slots)
// ============================================================================

struct ProfileManagerInner {
    sys_version: AtomicU32,
}

type PProfMgr = *mut ComObj<ProfileManagerInner>;

static SYSTEM_PROFILES: &[(&str, &str, bool, bool)] = &[
    ("Windows Media Audio 9.2 (128 kbps)", "Stereo audio profile", true, false),
    ("Windows Media Video 9 (1 Mbps)", "Audio + Video profile", true, true),
];

unsafe extern "win64" fn pm_qi(
    this: PProfMgr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMProfileManager, IID_IWMProfileManager2])
}

unsafe extern "win64" fn pm_create_empty_profile(
    this: PProfMgr,
    version: u32,
    pp_profile: *mut *mut c_void,
) -> HRESULT {
    if pp_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !matches!(version, WMT_VER_4_0 | WMT_VER_7_0 | WMT_VER_8_0 | WMT_VER_9_0) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        pp_profile,
        create_profile(version, String::new(), String::new()),
    );
    S_OK
}

unsafe extern "win64" fn pm_load_profile_by_id(
    this: PProfMgr,
    guid_profile: *const Guid,
    pp_profile: *mut *mut c_void,
) -> HRESULT {
    if pp_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile);
    if this.is_null() || guid_profile.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(guid_profile) else {
        return E_POINTER;
    };
    let ver = ComObj::inner(this).sys_version.load(Ordering::Acquire);
    let prof = create_profile(ver, format!("Profile {g:?}"), String::new());
    let p_obj = &*(prof as PProfile);
    p_obj.inner.state.lock().unwrap_or_else(|e| e.into_inner()).profile_id = g;
    std::ptr::write_unaligned(pp_profile, prof);
    S_OK
}

fn extract_xml_attr(xml: &str, attr: &str) -> Option<String> {
    let pat = format!("{attr}=\"");
    let start = xml.find(&pat)? + pat.len();
    let rest = xml.get(start..)?;
    let end = rest.find('"')?;
    Some(rest.get(..end)?.to_string())
}

unsafe extern "win64" fn pm_load_profile_by_data(
    this: PProfMgr,
    pwsz_profile: *const u16,
    pp_profile: *mut *mut c_void,
) -> HRESULT {
    if pp_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile);
    if this.is_null() || pwsz_profile.is_null() {
        return E_INVALIDARG;
    }
    let xml = from_wide(pwsz_profile);
    if !xml.contains("<profile") {
        return NS_E_INVALIDPROFILE;
    }
    let ver = extract_xml_attr(&xml, "version")
        .and_then(|v| match v.as_str() {
            "262144" => Some(WMT_VER_4_0),
            "458752" => Some(WMT_VER_7_0),
            "524288" => Some(WMT_VER_8_0),
            "589824" => Some(WMT_VER_9_0),
            _ => None,
        })
        .unwrap_or(WMT_VER_9_0);
    let name = extract_xml_attr(&xml, "name").unwrap_or_default();
    let desc = extract_xml_attr(&xml, "description").unwrap_or_default();
    let prof = create_profile(ver, name, desc);
    std::ptr::write_unaligned(pp_profile, prof);
    S_OK
}

unsafe extern "win64" fn pm_save_profile(
    this: PProfMgr,
    p_profile: *mut c_void,
    pwsz_profile: *mut u16,
    pdw_len: *mut u32,
) -> HRESULT {
    if this.is_null() || p_profile.is_null() || pdw_len.is_null() {
        return E_INVALIDARG;
    }
    let mut ver = WMT_VER_9_0;
    let _ = crate::com::com_call_slot(p_profile, 3, (&mut ver as *mut u32) as u64, 0, 0);
    let mut name_len = 0u32;
    let _ = crate::com::com_call_slot(p_profile, 4, 0, (&mut name_len as *mut u32) as u64, 0);
    let mut name = String::new();
    if name_len > 0 && name_len < 4096 {
        let mut buf = vec![0u16; name_len as usize];
        if crate::com::com_call_slot(
            p_profile,
            4,
            buf.as_mut_ptr() as u64,
            (&mut name_len as *mut u32) as u64,
            0,
        ) == S_OK
        {
            name = from_wide(buf.as_ptr());
        }
    }
    let mut desc_len = 0u32;
    let _ = crate::com::com_call_slot(p_profile, 6, 0, (&mut desc_len as *mut u32) as u64, 0);
    let mut desc = String::new();
    if desc_len > 0 && desc_len < 4096 {
        let mut buf = vec![0u16; desc_len as usize];
        if crate::com::com_call_slot(
            p_profile,
            6,
            buf.as_mut_ptr() as u64,
            (&mut desc_len as *mut u32) as u64,
            0,
        ) == S_OK
        {
            desc = from_wide(buf.as_ptr());
        }
    }
    let xml = format!(
        "<profile version=\"{ver}\" storageformat=\"1\" name=\"{name}\" description=\"{desc}\"></profile>"
    );
    write_wide_out_u32(&xml, pwsz_profile, pdw_len)
}

unsafe extern "win64" fn pm_get_sys_profile_count(this: PProfMgr, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_count, SYSTEM_PROFILES.len() as u32);
    S_OK
}

unsafe extern "win64" fn pm_load_sys_profile(
    this: PProfMgr,
    index: u32,
    pp_profile: *mut *mut c_void,
) -> HRESULT {
    if pp_profile.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(&(name, desc, has_audio, has_video)) = SYSTEM_PROFILES.get(index as usize) else {
        return E_INVALIDARG;
    };
    let ver = ComObj::inner(this).sys_version.load(Ordering::Acquire);
    let prof = create_profile(ver, name.to_string(), desc.to_string());
    let mut stream_num = 1u16;
    if has_audio {
        let sc = create_stream_config(WMMEDIATYPE_AUDIO, stream_num);
        stream_num += 1;
        let _ = prof_add_stream(prof as PProfile, sc);
        com_call_release(sc);
    }
    if has_video {
        let sc = create_stream_config(WMMEDIATYPE_VIDEO, stream_num);
        let _ = prof_add_stream(prof as PProfile, sc);
        com_call_release(sc);
    }
    std::ptr::write_unaligned(pp_profile, prof);
    S_OK
}

unsafe extern "win64" fn pm_get_sys_profile_version(this: PProfMgr, pver: *mut u32) -> HRESULT {
    if pver.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pver, ComObj::inner(this).sys_version.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn pm_set_sys_profile_version(this: PProfMgr, version: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !matches!(version, WMT_VER_4_0 | WMT_VER_7_0 | WMT_VER_8_0 | WMT_VER_9_0) {
        return E_INVALIDARG;
    }
    ComObj::inner(this).sys_version.store(version, Ordering::Release);
    S_OK
}

fn profile_manager_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pm_qi as *const () as usize,
            com_add_ref::<ProfileManagerInner> as *const () as usize,
            com_release::<ProfileManagerInner> as *const () as usize,
            pm_create_empty_profile as *const () as usize,
            pm_load_profile_by_id as *const () as usize,
            pm_load_profile_by_data as *const () as usize,
            pm_save_profile as *const () as usize,
            pm_get_sys_profile_count as *const () as usize,
            pm_load_sys_profile as *const () as usize,
            pm_get_sys_profile_version as *const () as usize,
            pm_set_sys_profile_version as *const () as usize,
        ]
    })
}

// ============================================================================
// IWMMetadataEditor (6 slots) + IWMHeaderInfo3 (via QI tear-off)
// ============================================================================

struct EditorInner {
    opened_path: Mutex<Option<String>>,
    header_info: Arc<Mutex<HeaderInfoStore>>,
}
type PEditor = *mut ComObj<EditorInner>;

unsafe extern "win64" fn ed_qi(
    this: PEditor,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IWMMetadataEditor {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IWMHeaderInfo || iid == IID_IWMHeaderInfo2 || iid == IID_IWMHeaderInfo3 {
        let hi = create_header_info_tearoff(Arc::clone(&ComObj::inner(this).header_info));
        std::ptr::write_unaligned(ppv, hi);
        S_OK
    } else {
        warn_qi_failed_once("WMMetadataEditor", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ed_open(this: PEditor, filename: *const u16) -> HRESULT {
    if this.is_null() || filename.is_null() {
        return E_INVALIDARG;
    }
    let win_path = from_wide(filename);
    let host_path = crate::path::to_host(&win_path)
        .unwrap_or_else(|| std::path::PathBuf::from(&win_path));
    if let Ok(bytes) = std::fs::read(&host_path) {
        if let Ok(info) = parse_asf_header(&bytes) {
            ComObj::inner(this)
                .header_info
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .populate_from_asf(&info);
        }
        *ComObj::inner(this).opened_path.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(win_path);
        S_OK
    } else {
        NS_E_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn ed_close(this: PEditor) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).opened_path.lock().unwrap_or_else(|e| e.into_inner()) = None;
    S_OK
}

unsafe extern "win64" fn ed_flush(this: PEditor) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ComObj::inner(this).opened_path.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        return NS_E_INVALID_REQUEST;
    }
    S_OK
}

fn editor_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ed_qi as *const () as usize,
            com_add_ref::<EditorInner> as *const () as usize,
            com_release::<EditorInner> as *const () as usize,
            ed_open as *const () as usize,
            ed_close as *const () as usize,
            ed_flush as *const () as usize,
        ]
    })
}

// ============================================================================
// IWMIndexer / IWMIndexer2 (6 slots)
// ============================================================================

struct IndexerInner {
    config: Mutex<(u16, u32, u32)>,
}
type PIndexer = *mut ComObj<IndexerInner>;

unsafe extern "win64" fn idx_qi(
    this: PIndexer,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMIndexer, IID_IWMIndexer2])
}

unsafe extern "win64" fn idx_start_indexing(
    this: PIndexer,
    pwsz_url: *const u16,
    p_callback: *mut c_void,
    pv_context: *mut c_void,
) -> HRESULT {
    if this.is_null() || pwsz_url.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }
    let zero: u32 = 0;
    // IWMStatusCallback::OnStatus = slot 3
    let _ = crate::com::com_call_slot_raw(
        p_callback,
        3,
        &[
            WMT_CLOSED as u64,
            S_OK as u32 as u64,
            WMT_TYPE_DWORD as u64,
            (&zero as *const u32) as u64,
            pv_context as u64,
        ],
    );
    S_OK
}

unsafe extern "win64" fn idx_cancel(this: PIndexer) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn idx_configure(
    this: PIndexer,
    stream_num: u16,
    interval: u32,
    indexer_type: u32,
    _param: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).config.lock().unwrap_or_else(|e| e.into_inner()) =
        (stream_num, interval, indexer_type);
    S_OK
}

fn indexer_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            idx_qi as *const () as usize,
            com_add_ref::<IndexerInner> as *const () as usize,
            com_release::<IndexerInner> as *const () as usize,
            idx_start_indexing as *const () as usize,
            idx_cancel as *const () as usize,
            idx_configure as *const () as usize,
        ]
    })
}

// ============================================================================
// URL Extension / Scheme & Validation Helpers
// ============================================================================

const KNOWN_WM_EXTENSIONS: &[&str] = &[
    "asf", "wma", "wmv", "wm", "asx", "wax", "wvx", "wmx", "wpl", "mp3", "wav", "avi", "mpeg",
    "mpg", "mpe", "m1v", "mp2", "mpv2", "mp2v", "mpa", "mid", "midi", "rmi", "aif", "aifc",
    "aiff", "au", "snd", "cda", "ivf", "dvr-ms", "wtv",
];

const KNOWN_WM_SCHEMES: &[&str] = &[
    "http", "https", "mms", "mmsu", "mmst", "rtsp", "rtspu", "rtspt", "file", "httpd", "mmsd",
];

// ============================================================================
// Win64 DLL Exports (column 0, before unit tests)
// ============================================================================

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WMCheckURLExtension(pwsz_url: *const u16) -> HRESULT {
    if pwsz_url.is_null() {
        return E_INVALIDARG;
    }
    let url = from_wide(pwsz_url);
    // Strip query / fragment
    let base = url.split(&['?', '#'][..]).next().unwrap_or(&url);
    let Some((_, ext)) = base.rsplit_once('.') else {
        return NS_E_INVALID_NAME;
    };
    if KNOWN_WM_EXTENSIONS.iter().any(|k| k.eq_ignore_ascii_case(ext)) {
        S_OK
    } else {
        NS_E_INVALID_NAME
    }
}

pub unsafe extern "win64" fn WMCheckURLScheme(pwsz_scheme: *const u16) -> HRESULT {
    if pwsz_scheme.is_null() {
        return E_INVALIDARG;
    }
    let raw = from_wide(pwsz_scheme);
    let scheme = raw.split(':').next().unwrap_or(&raw).trim();
    if KNOWN_WM_SCHEMES.iter().any(|k| k.eq_ignore_ascii_case(scheme)) {
        S_OK
    } else {
        NS_E_INVALID_NAME
    }
}

pub unsafe extern "win64" fn WMCreateBackupRestorer(
    p_callback: *mut c_void,
    pp_backup: *mut *mut c_void,
) -> HRESULT {
    if pp_backup.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_backup);
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn WMCreateBackupRestorerPrivate(
    p_callback: *mut c_void,
    pp_backup: *mut *mut c_void,
) -> HRESULT {
    WMCreateBackupRestorer(p_callback, pp_backup)
}

pub unsafe extern "win64" fn WMCreateEditor(pp_editor: *mut *mut c_void) -> HRESULT {
    if pp_editor.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_editor);
    let obj = ComObj::new(
        editor_vtable(),
        EditorInner {
            opened_path: Mutex::new(None),
            header_info: Arc::new(Mutex::new(HeaderInfoStore::default())),
        },
    );
    std::ptr::write_unaligned(pp_editor, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WMCreateIndexer(pp_indexer: *mut *mut c_void) -> HRESULT {
    if pp_indexer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_indexer);
    let obj = ComObj::new(indexer_vtable(), IndexerInner { config: Mutex::new((0, 1000, 0)) });
    std::ptr::write_unaligned(pp_indexer, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WMCreateProfileManager(pp_profile_manager: *mut *mut c_void) -> HRESULT {
    if pp_profile_manager.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_profile_manager);
    let obj = ComObj::new(
        profile_manager_vtable(),
        ProfileManagerInner { sys_version: AtomicU32::new(WMT_VER_9_0) },
    );
    std::ptr::write_unaligned(pp_profile_manager, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn WMCreateReader(
    p_unk_cert: *mut c_void,
    dw_rights: u32,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    reader::create_async_reader(p_unk_cert, dw_rights, pp_reader)
}

pub unsafe extern "win64" fn WMCreateReaderPriv(pp_reader: *mut *mut c_void) -> HRESULT {
    reader::create_async_reader(std::ptr::null_mut(), 0, pp_reader)
}

pub unsafe extern "win64" fn WMCreateSyncReader(
    p_unk_cert: *mut c_void,
    dw_rights: u32,
    pp_sync_reader: *mut *mut c_void,
) -> HRESULT {
    reader::create_sync_reader(p_unk_cert, dw_rights, pp_sync_reader)
}

pub unsafe extern "win64" fn WMCreateSyncReaderPriv(pp_sync_reader: *mut *mut c_void) -> HRESULT {
    reader::create_sync_reader(std::ptr::null_mut(), 0, pp_sync_reader)
}

pub unsafe extern "win64" fn WMCreateWriter(
    p_unk_reserved: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    writer::create_writer(p_unk_reserved, pp_writer)
}

pub unsafe extern "win64" fn WMCreateWriterPriv(pp_writer: *mut *mut c_void) -> HRESULT {
    writer::create_writer(std::ptr::null_mut(), pp_writer)
}

pub unsafe extern "win64" fn WMCreateWriterFileSink(pp_sink: *mut *mut c_void) -> HRESULT {
    writer::create_file_sink(pp_sink)
}

pub unsafe extern "win64" fn WMCreateWriterNetworkSink(pp_sink: *mut *mut c_void) -> HRESULT {
    writer::create_network_sink(pp_sink)
}

pub unsafe extern "win64" fn WMCreateWriterPushSink(pp_sink: *mut *mut c_void) -> HRESULT {
    writer::create_push_sink(pp_sink)
}

pub unsafe extern "win64" fn WMIsAvailableOffline(
    pwsz_url: *const u16,
    _pwsz_language: *const u16,
    pf_is_available: *mut BOOL,
) -> HRESULT {
    if pwsz_url.is_null() || pf_is_available.is_null() {
        return E_INVALIDARG;
    }
    let url = from_wide(pwsz_url);
    let lower = url.to_ascii_lowercase();
    let available = if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mms://")
        || lower.starts_with("rtsp://")
    {
        false
    } else {
        let stripped = url.strip_prefix("file:///").or_else(|| url.strip_prefix("file://")).unwrap_or(&url);
        let host = crate::path::to_host(stripped)
            .unwrap_or_else(|| std::path::PathBuf::from(stripped));
        host.is_file()
    };
    std::ptr::write_unaligned(pf_is_available, if available { TRUE } else { FALSE });
    S_OK
}

pub unsafe extern "win64" fn WMIsContentProtected(
    pwsz_file_name: *const u16,
    pf_is_protected: *mut BOOL,
) -> HRESULT {
    if pwsz_file_name.is_null() || pf_is_protected.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pf_is_protected, FALSE);
    let win_path = from_wide(pwsz_file_name);
    let host = crate::path::to_host(&win_path)
        .unwrap_or_else(|| std::path::PathBuf::from(&win_path));
    let Ok(bytes) = std::fs::read(&host) else {
        return S_FALSE;
    };
    match parse_asf_header(&bytes) {
        Ok(info) => {
            std::ptr::write_unaligned(
                pf_is_protected,
                if info.is_protected { TRUE } else { FALSE },
            );
            S_OK
        }
        Err(_) => S_FALSE,
    }
}

pub unsafe extern "win64" fn WMValidateData(
    pb_data: *const u8,
    pdw_data_size: *mut u32,
) -> HRESULT {
    if pdw_data_size.is_null() {
        return E_INVALIDARG;
    }
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_size, ASF_MIN_HEADER_SIZE as u32);
        return S_OK;
    }
    let sz = std::ptr::read_unaligned(pdw_data_size) as usize;
    if sz < ASF_MIN_HEADER_SIZE {
        return NS_E_INVALID_DATA;
    }
    let slice = std::slice::from_raw_parts(pb_data, sz);
    match parse_asf_header_size(slice) {
        Ok(_) => S_OK,
        Err(_) => NS_E_INVALID_DATA,
    }
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot};
    use crate::misc::wmasf::{build_asf_header_bytes, ASF_AUDIO_MEDIA};
    use crate::strings::to_wide_z;

    #[test]
    fn wmvcore_url_scheme_extension_and_validate_data() {
        unsafe {
            assert_eq!(WMCheckURLExtension(std::ptr::null()), E_INVALIDARG);
            assert_eq!(WMCheckURLExtension(to_wide_z("movie.wmv").as_ptr()), S_OK);
            assert_eq!(WMCheckURLExtension(to_wide_z("http://host/song.WMA?x=1").as_ptr()), S_OK);
            assert_eq!(WMCheckURLExtension(to_wide_z("readme.txt").as_ptr()), NS_E_INVALID_NAME);

            assert_eq!(WMCheckURLScheme(std::ptr::null()), E_INVALIDARG);
            assert_eq!(WMCheckURLScheme(to_wide_z("mms://example/live").as_ptr()), S_OK);
            assert_eq!(WMCheckURLScheme(to_wide_z("https").as_ptr()), S_OK);
            assert_eq!(WMCheckURLScheme(to_wide_z("gopher").as_ptr()), NS_E_INVALID_NAME);

            let mut min_sz = 0u32;
            assert_eq!(WMValidateData(std::ptr::null(), &mut min_sz), S_OK);
            assert_eq!(min_sz as usize, ASF_MIN_HEADER_SIZE);

            let hdr = build_asf_header_bytes(
                Guid::ZERO,
                10_000_000,
                3200,
                3200,
                64_000,
                &[(1, ASF_AUDIO_MEDIA, &[])],
            );
            let mut sz = hdr.len() as u32;
            assert_eq!(WMValidateData(hdr.as_ptr(), &mut sz), S_OK);

            let junk = [0u8; 64];
            let mut jsz = junk.len() as u32;
            assert_eq!(WMValidateData(junk.as_ptr(), &mut jsz), NS_E_INVALID_DATA);

            let mut prot = TRUE;
            assert_eq!(
                WMIsContentProtected(to_wide_z("nonexistent_file_xyz.wmv").as_ptr(), &mut prot),
                S_FALSE
            );
            assert_eq!(prot, FALSE);
        }
    }

    #[test]
    fn wmvcore_profile_manager_and_profile_lifecycle() {
        unsafe {
            let mut pm: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateProfileManager(&mut pm), S_OK);
            assert!(!pm.is_null());

            // QI to IWMProfileManager2
            let mut pm2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(pm, &IID_IWMProfileManager2, &mut pm2), S_OK);
            assert_eq!(pm, pm2);
            com_call_release(pm2);

            // Create empty profile (slot 3)
            let mut prof: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(pm, 3, WMT_VER_9_0 as u64, (&mut prof as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert!(!prof.is_null());

            // Set/Get profile name (slot 5 / slot 4)
            let pname = to_wide_z("TestProfile");
            assert_eq!(com_call_slot(prof, 5, pname.as_ptr() as u64, 0, 0), S_OK);
            let mut cch = 0u32;
            assert_eq!(com_call_slot(prof, 4, 0, (&mut cch as *mut u32) as u64, 0), S_OK);
            assert_eq!(cch, 12);

            // CreateNewStream (slot 15) + AddStream (slot 13) + GetStreamCount (slot 8)
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    prof,
                    15,
                    (&WMMEDIATYPE_AUDIO as *const Guid) as u64,
                    (&mut sc as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(com_call_slot(prof, 13, sc as u64, 0, 0), S_OK);
            let mut sc_count = 0u32;
            assert_eq!(com_call_slot(prof, 8, (&mut sc_count as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(sc_count, 1);

            // SaveProfile (slot 6) & LoadProfileByData (slot 5)
            let mut xml_len = 0u32;
            assert_eq!(
                com_call_slot(pm, 6, prof as u64, 0, (&mut xml_len as *mut u32) as u64),
                S_OK
            );
            let mut xml_buf = vec![0u16; xml_len as usize];
            assert_eq!(
                com_call_slot(
                    pm,
                    6,
                    prof as u64,
                    xml_buf.as_mut_ptr() as u64,
                    (&mut xml_len as *mut u32) as u64,
                ),
                S_OK
            );
            let mut loaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    pm,
                    5,
                    xml_buf.as_ptr() as u64,
                    (&mut loaded as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!loaded.is_null());

            com_call_release(loaded);
            com_call_release(sc);
            com_call_release(prof);
            com_call_release(pm);
        }
    }

    #[test]
    fn wmvcore_readers_writer_sinks_editor_and_indexer() {
        unsafe {
            // SyncReader
            let mut sr: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateSyncReader(std::ptr::null_mut(), 0, &mut sr), S_OK);
            let mut hi: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(sr, &IID_IWMHeaderInfo3, &mut hi), S_OK);
            assert!(!hi.is_null());
            let mut out_cnt = 99u32;
            assert_eq!(com_call_slot(sr, 14, (&mut out_cnt as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(out_cnt, 0);
            com_call_release(hi);
            com_call_release(sr);

            // Async Reader
            let mut r: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateReader(std::ptr::null_mut(), 0, &mut r), S_OK);
            let mut adv: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(r, &IID_IWMReaderAdvanced6, &mut adv), S_OK);
            assert!(!adv.is_null());
            com_call_release(adv);
            com_call_release(r);

            // Writer + File/Network/Push Sinks + AllocateSample
            let mut w: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateWriter(std::ptr::null_mut(), &mut w), S_OK);
            let mut wadv: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(w, &IID_IWMWriterAdvanced3, &mut wadv), S_OK);
            let mut fsink: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateWriterFileSink(&mut fsink), S_OK);
            let mut nsink: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateWriterNetworkSink(&mut nsink), S_OK);
            let mut psink: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateWriterPushSink(&mut psink), S_OK);

            // AddSink (slot 5 on IWMWriterAdvanced) & GetSinkCount (slot 3)
            assert_eq!(com_call_slot(wadv, 5, fsink as u64, 0, 0), S_OK);
            let mut scount = 0u32;
            assert_eq!(com_call_slot(wadv, 3, (&mut scount as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(scount, 1);

            // AllocateSample (slot 13 on IWMWriter) -> INSSBuffer
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(w, 13, 256, (&mut sample as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert!(!sample.is_null());
            let mut max_len = 0u32;
            assert_eq!(com_call_slot(sample, 5, (&mut max_len as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(max_len, 256);

            com_call_release(sample);
            com_call_release(psink);
            com_call_release(nsink);
            com_call_release(fsink);
            com_call_release(wadv);
            com_call_release(w);

            // Metadata Editor + Indexer
            let mut ed: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateEditor(&mut ed), S_OK);
            let mut ed_hi: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ed, &IID_IWMHeaderInfo, &mut ed_hi), S_OK);
            let val: u32 = 42;
            assert_eq!(
                crate::com::com_call_slot_raw(
                    ed_hi,
                    6,
                    &[
                        0,
                        to_wide_z("Custom").as_ptr() as u64,
                        WMT_TYPE_DWORD as u64,
                        (&val as *const u32) as u64,
                        4,
                    ]
                ),
                Some(S_OK as u64)
            );
            let mut attr_cnt = 0u16;
            assert_eq!(com_call_slot(ed_hi, 3, 0, (&mut attr_cnt as *mut u16) as u64, 0), S_OK);
            assert_eq!(attr_cnt, 1);
            com_call_release(ed_hi);
            com_call_release(ed);

            let mut idx: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateIndexer(&mut idx), S_OK);
            assert_eq!(com_call_slot(idx, 4, 0, 0, 0), S_OK);
            com_call_release(idx);
        }
    }

    #[test]
    fn wmvcore_file_sink3_24_slots_and_wide_out_u16_clamping() {
        unsafe {
            // Verify IWMWriterFileSink3 slots 19 (GetMode), 21/22 (UnbufferedIO), 23 (CompleteOperations)
            let mut fsink: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateWriterFileSink(&mut fsink), S_OK);
            let mut fs3: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fsink, &IID_IWMWriterFileSink3, &mut fs3), S_OK);

            // GetMode null check -> E_POINTER; non-null writes initialized value
            assert_eq!(com_call_slot(fs3, 19, 0, 0, 0), E_POINTER);
            let mut mode = 0xDEAD_BEEFu32;
            assert_eq!(com_call_slot(fs3, 19, (&mut mode as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(mode, 0);

            // SetUnbufferedIO(TRUE, FALSE) -> GetUnbufferedIO returns TRUE; null -> E_POINTER
            assert_eq!(com_call_slot(fs3, 21, TRUE as u64, FALSE as u64, 0), S_OK);
            assert_eq!(com_call_slot(fs3, 22, 0, 0, 0), E_POINTER);
            let mut unbuf: BOOL = FALSE;
            assert_eq!(com_call_slot(fs3, 22, (&mut unbuf as *mut BOOL) as u64, 0, 0), S_OK);
            assert_eq!(unbuf, TRUE);

            // CompleteOperations (slot 23)
            assert_eq!(com_call_slot(fs3, 23, 0, 0, 0), S_OK);

            // Verify IID_IWMWriterFileSink2 matches Windows SDK wmsdkidl.h GUID
            let sdk_fs2 = guid("14282ba7-4aef-4205-8ce5-c229035a05bc");
            let mut fs2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fsink, &sdk_fs2, &mut fs2), S_OK);
            assert!(!fs2.is_null());
            com_call_release(fs2);

            com_call_release(fs3);
            com_call_release(fsink);

            // Verify IWMWriterNetworkSink slot 12 = GetHostURL, slot 13 = Open
            let mut nsink: *mut c_void = std::ptr::null_mut();
            assert_eq!(WMCreateWriterNetworkSink(&mut nsink), S_OK);
            let mut port = 9090u32;
            assert_eq!(com_call_slot(nsink, 13, (&mut port as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(port, 9090);
            let mut cch = 0u32;
            assert_eq!(com_call_slot(nsink, 12, 0, (&mut cch as *mut u32) as u64, 0), S_OK);
            assert!(cch > 0);
            let mut url_buf = vec![0u16; cch as usize];
            assert_eq!(
                com_call_slot(
                    nsink,
                    12,
                    url_buf.as_mut_ptr() as u64,
                    (&mut cch as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(from_wide(url_buf.as_ptr()), "http://localhost:9090/");
            com_call_release(nsink);

            // Verify write_wide_out_u16 clamps oversized strings safely with NUL terminator
            let huge = "A".repeat((u16::MAX as usize) + 100);
            let mut len = 0u16;
            assert_eq!(write_wide_out_u16(&huge, std::ptr::null_mut(), &mut len), S_OK);
            assert_eq!(len, u16::MAX);
            let mut buf = vec![0xBEEFu16; u16::MAX as usize];
            let mut cap = u16::MAX;
            assert_eq!(write_wide_out_u16(&huge, buf.as_mut_ptr(), &mut cap), S_OK);
            assert_eq!(cap, u16::MAX);
            assert_eq!(buf[0], b'A' as u16);
            assert_eq!(buf[(u16::MAX as usize) - 1], 0);
        }
    }
}
