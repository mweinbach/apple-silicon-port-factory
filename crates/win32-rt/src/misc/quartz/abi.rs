// Ported from Wine 11.23 dlls/quartz/ (LGPL-2.1-or-later)
//! Shared DirectShow ABI definitions, GUIDs, HRESULTs, media-type helpers,
//! and lightweight RIFF/AVI/WAVE media metadata probing.

#![allow(non_upper_case_globals, dead_code)]

use crate::com::{guid, write_null_out, Guid};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::types::*;
use std::ffi::c_void;
use std::path::Path;

// ---------------------------------------------------------------------------
// Standard COM / DirectShow HRESULTs (vfwmsgs.h / winerror.h)
// ---------------------------------------------------------------------------

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
pub const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as HRESULT;
pub const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as HRESULT;
pub const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;
pub const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;

pub const VFW_S_NO_MORE_ITEMS: HRESULT = 0x0004_0103;
pub const VFW_S_DUPLICATE_NAME: HRESULT = 0x0004_022D;
pub const VFW_S_STATE_INTERMEDIATE: HRESULT = 0x0004_0237;
pub const VFW_S_PARTIAL_RENDER: HRESULT = 0x0004_0242;
pub const VFW_S_SOME_DATA_IGNORED: HRESULT = 0x0004_0245;
pub const VFW_S_CONNECTIONS_DEFERRED: HRESULT = 0x0004_0246;

pub const VFW_E_INVALIDMEDIATYPE: HRESULT = 0x8004_0200u32 as HRESULT;
pub const VFW_E_INVALIDSUBTYPE: HRESULT = 0x8004_0201u32 as HRESULT;
pub const VFW_E_ALREADY_CONNECTED: HRESULT = 0x8004_0204u32 as HRESULT;
pub const VFW_E_NO_ACCEPTABLE_TYPES: HRESULT = 0x8004_0207u32 as HRESULT;
pub const VFW_E_NOT_CONNECTED: HRESULT = 0x8004_0209u32 as HRESULT;
pub const VFW_E_NO_ALLOCATOR: HRESULT = 0x8004_020Au32 as HRESULT;
pub const VFW_E_RUNTIME_ERROR: HRESULT = 0x8004_020Bu32 as HRESULT;
pub const VFW_E_BUFFER_NOTSET: HRESULT = 0x8004_020Cu32 as HRESULT;
pub const VFW_E_BUFFER_OVERFLOW: HRESULT = 0x8004_020Du32 as HRESULT;
pub const VFW_E_BADALIGN: HRESULT = 0x8004_020Eu32 as HRESULT;
pub const VFW_E_ALREADY_COMMITTED: HRESULT = 0x8004_020Fu32 as HRESULT;
pub const VFW_E_BUFFERS_OUTSTANDING: HRESULT = 0x8004_0210u32 as HRESULT;
pub const VFW_E_NOT_COMMITTED: HRESULT = 0x8004_0211u32 as HRESULT;
pub const VFW_E_NO_CLOCK: HRESULT = 0x8004_0213u32 as HRESULT;
pub const VFW_E_NO_INTERFACE: HRESULT = 0x8004_0215u32 as HRESULT;
pub const VFW_E_NOT_FOUND: HRESULT = 0x8004_0216u32 as HRESULT;
pub const VFW_E_CANNOT_CONNECT: HRESULT = 0x8004_0217u32 as HRESULT;
pub const VFW_E_CANNOT_RENDER: HRESULT = 0x8004_0218u32 as HRESULT;
pub const VFW_E_NOT_STOPPED: HRESULT = 0x8004_0224u32 as HRESULT;
pub const VFW_E_NOT_PAUSED: HRESULT = 0x8004_0225u32 as HRESULT;
pub const VFW_E_NOT_RUNNING: HRESULT = 0x8004_0226u32 as HRESULT;
pub const VFW_E_WRONG_STATE: HRESULT = 0x8004_0227u32 as HRESULT;
pub const VFW_E_DUPLICATE_NAME: HRESULT = 0x8004_022Du32 as HRESULT;
pub const VFW_E_TIMEOUT: HRESULT = 0x8004_022Eu32 as HRESULT;
pub const VFW_E_INVALID_FILE_FORMAT: HRESULT = 0x8004_022Fu32 as HRESULT;
pub const VFW_E_UNKNOWN_FILE_TYPE: HRESULT = 0x8004_0240u32 as HRESULT;
pub const VFW_E_CANNOT_LOAD_SOURCE_FILTER: HRESULT = 0x8004_0241u32 as HRESULT;
pub const VFW_E_SAMPLE_TIME_NOT_SET: HRESULT = 0x8004_0249u32 as HRESULT;
pub const VFW_E_MEDIA_TIME_NOT_SET: HRESULT = 0x8004_0251u32 as HRESULT;
pub const VFW_E_NO_TIME_FORMAT_SET: HRESULT = 0x8004_0252u32 as HRESULT;
pub const VFW_E_NOT_IN_GRAPH: HRESULT = 0x8004_025Fu32 as HRESULT;
pub const VFW_E_NO_TIME_FORMAT: HRESULT = 0x8004_0261u32 as HRESULT;
pub const VFW_E_BUFFER_UNDERFLOW: HRESULT = 0x8004_0264u32 as HRESULT;
pub const VFW_E_UNSUPPORTED_STREAM: HRESULT = 0x8004_0265u32 as HRESULT;

// ---------------------------------------------------------------------------
// DirectShow CLSIDs (quartz.dll, uuids.h)
// ---------------------------------------------------------------------------

pub const CLSID_SystemClock: Guid = guid("e436ebb1-524f-11ce-9f53-0020af0ba770");
pub const CLSID_FilterMapper: Guid = guid("e436ebb2-524f-11ce-9f53-0020af0ba770");
pub const CLSID_FilterGraph: Guid = guid("e436ebb3-524f-11ce-9f53-0020af0ba770");
pub const CLSID_AsyncReader: Guid = guid("e436ebb5-524f-11ce-9f53-0020af0ba770");
pub const CLSID_FilterGraphNoThread: Guid = guid("e436ebb8-524f-11ce-9f53-0020af0ba770");
pub const CLSID_FilterMapper2: Guid = guid("cda42200-bd88-11d0-bd4e-00a0c911ce86");
pub const CLSID_MemoryAllocator: Guid = guid("1e651cc0-b199-11d0-8212-00c04fc32c45");
pub const CLSID_SeekingPassThru: Guid = guid("060af76c-68dd-11d0-8fc1-00c04fd9189d");
pub const CLSID_VideoRenderer: Guid = guid("70e102b0-5556-11ce-97c0-00aa0055595a");
pub const CLSID_VideoRendererDefault: Guid = guid("6bc1cffa-8fc1-4261-ac22-cfb4cc38db50");
pub const CLSID_VideoMixingRenderer: Guid = guid("b87beb7b-8d29-423f-ae4d-6582c10175ac");
pub const CLSID_VideoMixingRenderer9: Guid = guid("51b4abf3-748f-4e3b-a276-c828330e926a");
pub const CLSID_AllocPresenter: Guid = guid("99d54f63-1a69-41ae-aa4d-c976eb3f0713");
pub const CLSID_DSoundRender: Guid = guid("79376820-07d0-11cf-a24d-0020afd79767");
pub const CLSID_AudioRender: Guid = guid("e30629d1-27e5-11ce-875d-00608cb78066");
pub const CLSID_AviSplitter: Guid = guid("1b544c20-fd0b-11ce-8c63-00aa0044b51e");
pub const CLSID_AVIDec: Guid = guid("cf49d4e0-1115-11ce-b03a-0020af0ba770");
pub const CLSID_MPEG1Splitter: Guid = guid("336475d0-942a-11ce-a870-00aa002feab5");
pub const CLSID_WAVEParser: Guid = guid("d51bd5a1-7548-11cf-a520-0080c77ef58a");
pub const CLSID_ACMWrapper: Guid = guid("6a08cf80-0e18-11cf-a24d-0020afd79767");
pub const CLSID_Colour: Guid = guid("1643e180-90f5-11ce-97d5-00aa0055595a");
pub const CLSID_CMpegAudioCodec: Guid = guid("4a2286e0-7bef-11ce-9bd9-0000e202599c");
pub const CLSID_CMpegVideoCodec: Guid = guid("feb50740-7bef-11ce-9bd9-0000e202599c");

// ---------------------------------------------------------------------------
// DirectShow Interface IIDs (axcore.idl / axextend.idl / control.idl)
// ---------------------------------------------------------------------------

pub const IID_IReferenceClock: Guid = guid("56a86897-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IPin: Guid = guid("56a86891-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IEnumPins: Guid = guid("56a86892-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IEnumFilters: Guid = guid("56a86893-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IEnumMediaTypes: Guid = guid("89c31040-846b-11ce-97d3-00aa0055595a");
pub const IID_IBaseFilter: Guid = guid("56a86895-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IMediaFilter: Guid = guid("56a86899-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IMediaSample: Guid = guid("56a8689a-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IMediaSample2: Guid = guid("36b73884-c2c8-11cf-8b46-00805f6cef60");
pub const IID_IMemAllocator: Guid = guid("56a8689c-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IFilterGraph: Guid = guid("56a8689f-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IGraphBuilder: Guid = guid("56a868a9-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IFilterGraph2: Guid = guid("36b73882-c2c8-11cf-8b46-00805f6cef60");
pub const IID_IAsyncReader: Guid = guid("56a868aa-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IFileSourceFilter: Guid = guid("56a868a6-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IFileSinkFilter: Guid = guid("a2104830-7c70-11cf-8bce-00aa00a3f1a6");
pub const IID_IFileSinkFilter2: Guid = guid("00855b90-ce1b-11d0-bd4f-00a0c911ce86");
pub const IID_IFilterMapper: Guid = guid("56a868a3-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IFilterMapper2: Guid = guid("b79bb0b0-33c1-11d1-abe1-00a0c905f375");
pub const IID_IMediaSeeking: Guid = guid("36b73880-c2c8-11cf-8b46-00805f6cef60");
pub const IID_ISeekingPassThru: Guid = guid("36b73883-c2c8-11cf-8b46-00805f6cef60");
pub const IID_IMediaControl: Guid = guid("56a868b1-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IMediaPosition: Guid = guid("56a868b2-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IBasicAudio: Guid = guid("56a868b3-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IVideoWindow: Guid = guid("56a868b4-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IBasicVideo: Guid = guid("56a868b5-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IBasicVideo2: Guid = guid("329bb360-f6ea-11d1-9038-00a0c9697298");
pub const IID_IMediaEvent: Guid = guid("56a868b6-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IMediaEventEx: Guid = guid("56a868c0-0ad4-11ce-b03a-0020af0ba770");
pub const IID_IVideoFrameStep: Guid = guid("e46a9787-2b71-444d-a4b5-1fab7b708d6a");
pub const IID_IAMFilterMiscFlags: Guid = guid("2dd74950-a890-11d1-abe8-00a0c905f375");

// ---------------------------------------------------------------------------
// Time Format & Media Type GUIDs (uuids.h)
// ---------------------------------------------------------------------------

pub const TIME_FORMAT_NONE: Guid = guid("00000000-0000-0000-0000-000000000000");
pub const TIME_FORMAT_FRAME: Guid = guid("7b785570-8c82-11cf-bc0c-00aa00ac74f6");
pub const TIME_FORMAT_BYTE: Guid = guid("7b785571-8c82-11cf-bc0c-00aa00ac74f6");
pub const TIME_FORMAT_SAMPLE: Guid = guid("7b785572-8c82-11cf-bc0c-00aa00ac74f6");
pub const TIME_FORMAT_FIELD: Guid = guid("7b785573-8c82-11cf-bc0c-00aa00ac74f6");
pub const TIME_FORMAT_MEDIA_TIME: Guid = guid("7b785574-8c82-11cf-bc0c-00aa00ac74f6");

pub const MEDIATYPE_Video: Guid = guid("73646976-0000-0010-8000-00aa00389b71");
pub const MEDIATYPE_Audio: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
pub const MEDIATYPE_Stream: Guid = guid("e436eb83-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_Avi: Guid = guid("e436eb88-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_WAVE: Guid = guid("e436eb8b-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_RGB24: Guid = guid("e436eb7d-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_RGB32: Guid = guid("e436eb7e-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_PCM: Guid = guid("00000001-0000-0010-8000-00aa00389b71");
pub const FORMAT_VideoInfo: Guid = guid("05589f80-c356-11ce-bf01-00aa0055595a");
pub const FORMAT_WaveFormatEx: Guid = guid("05589f81-c356-11ce-bf01-00aa0055595a");

// ---------------------------------------------------------------------------
// DirectShow Enums & Event Codes (axcore.idl / evcode.h)
// ---------------------------------------------------------------------------

pub const STATE_STOPPED: i32 = 0;
pub const STATE_PAUSED: i32 = 1;
pub const STATE_RUNNING: i32 = 2;

pub const PINDIR_INPUT: u32 = 0;
pub const PINDIR_OUTPUT: u32 = 1;

pub const AM_SEEKING_NO_POSITIONING: u32 = 0x00;
pub const AM_SEEKING_ABSOLUTE_POSITIONING: u32 = 0x01;
pub const AM_SEEKING_RELATIVE_POSITIONING: u32 = 0x02;
pub const AM_SEEKING_INCREMENTAL_POSITIONING: u32 = 0x03;
pub const AM_SEEKING_POSITIONING_BITS_MASK: u32 = 0x03;
pub const AM_SEEKING_RETURN_TIME: u32 = 0x08;

pub const AM_SEEKING_CAN_SEEK_ABSOLUTE: u32 = 0x001;
pub const AM_SEEKING_CAN_SEEK_FORWARDS: u32 = 0x002;
pub const AM_SEEKING_CAN_SEEK_BACKWARDS: u32 = 0x004;
pub const AM_SEEKING_CAN_GET_CURRENT_POS: u32 = 0x008;
pub const AM_SEEKING_CAN_GET_STOP_POS: u32 = 0x010;
pub const AM_SEEKING_CAN_GET_DURATION: u32 = 0x020;

pub const EC_COMPLETE: i32 = 0x01;
pub const EC_USERABORT: i32 = 0x02;
pub const EC_ERRORABORT: i32 = 0x03;
pub const EC_PAUSED: i32 = 0x0E;
pub const EC_CLOCK_CHANGED: i32 = 0x0D;
pub const EC_VIDEO_SIZE_CHANGED: i32 = 0x0A;

pub const OATRUE: i32 = -1;
pub const OAFALSE: i32 = 0;

pub const MAX_FILTER_NAME: usize = 128;
pub const MAX_PIN_NAME: usize = 128;

// ---------------------------------------------------------------------------
// DirectShow ABI Structs (x86-64 exact layouts)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AmMediaType {
    pub majortype: Guid,
    pub subtype: Guid,
    pub b_fixed_size_samples: BOOL,
    pub b_temporal_compression: BOOL,
    pub l_sample_size: u32,
    pub formattype: Guid,
    pub p_unk: *mut c_void,
    pub cb_format: u32,
    pub pb_format: *mut u8,
}

const _: () = assert!(std::mem::size_of::<AmMediaType>() == 88);

impl Default for AmMediaType {
    fn default() -> Self {
        Self {
            majortype: Guid::ZERO,
            subtype: Guid::ZERO,
            b_fixed_size_samples: TRUE,
            b_temporal_compression: FALSE,
            l_sample_size: 1,
            formattype: Guid::ZERO,
            p_unk: std::ptr::null_mut(),
            cb_format: 0,
            pb_format: std::ptr::null_mut(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OwnedMediaType {
    pub majortype: Guid,
    pub subtype: Guid,
    pub b_fixed_size_samples: BOOL,
    pub b_temporal_compression: BOOL,
    pub l_sample_size: u32,
    pub formattype: Guid,
    pub format: Vec<u8>,
}

impl Default for OwnedMediaType {
    fn default() -> Self {
        Self {
            majortype: Guid::ZERO,
            subtype: Guid::ZERO,
            b_fixed_size_samples: TRUE,
            b_temporal_compression: FALSE,
            l_sample_size: 1,
            formattype: Guid::ZERO,
            format: Vec::new(),
        }
    }
}

impl OwnedMediaType {
    pub unsafe fn read_from(src: *const AmMediaType) -> Option<Self> {
        if src.is_null() {
            return None;
        }
        let mt = std::ptr::read_unaligned(src);
        let format = if mt.cb_format > 0 {
            let n = mt.cb_format as usize;
            if mt.pb_format.is_null() || n > 16 * 1024 * 1024 {
                return None;
            }
            let mut v = Vec::new();
            v.try_reserve_exact(n).ok()?;
            v.resize(n, 0);
            std::ptr::copy_nonoverlapping(mt.pb_format, v.as_mut_ptr(), n);
            v
        } else {
            Vec::new()
        };
        Some(Self {
            majortype: mt.majortype,
            subtype: mt.subtype,
            b_fixed_size_samples: mt.b_fixed_size_samples,
            b_temporal_compression: mt.b_temporal_compression,
            l_sample_size: mt.l_sample_size,
            formattype: mt.formattype,
            format,
        })
    }

    pub unsafe fn write_to(&self, dst: *mut AmMediaType) -> HRESULT {
        if dst.is_null() {
            return E_POINTER;
        }
        let pb_format = if !self.format.is_empty() {
            let buf = CoTaskMemAlloc(self.format.len()) as *mut u8;
            if buf.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(self.format.as_ptr(), buf, self.format.len());
            buf
        } else {
            std::ptr::null_mut()
        };
        let mt = AmMediaType {
            majortype: self.majortype,
            subtype: self.subtype,
            b_fixed_size_samples: self.b_fixed_size_samples,
            b_temporal_compression: self.b_temporal_compression,
            l_sample_size: self.l_sample_size,
            formattype: self.formattype,
            p_unk: std::ptr::null_mut(),
            cb_format: self.format.len() as u32,
            pb_format,
        };
        std::ptr::write_unaligned(dst, mt);
        S_OK
    }

    pub unsafe fn alloc_co_task(&self) -> Result<*mut AmMediaType, HRESULT> {
        let p = CoTaskMemAlloc(std::mem::size_of::<AmMediaType>()) as *mut AmMediaType;
        if p.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let hr = self.write_to(p);
        if hr < 0 {
            CoTaskMemFree(p as *mut c_void);
            return Err(hr);
        }
        Ok(p)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocatorProperties {
    pub c_buffers: i32,
    pub cb_buffer: i32,
    pub cb_align: i32,
    pub cb_prefix: i32,
}

const _: () = assert!(std::mem::size_of::<AllocatorProperties>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PinInfo {
    pub p_filter: *mut c_void,
    pub dir: u32,
    pub ach_name: [u16; MAX_PIN_NAME],
}

impl Default for PinInfo {
    fn default() -> Self {
        Self {
            p_filter: std::ptr::null_mut(),
            dir: 0,
            ach_name: [0; MAX_PIN_NAME],
        }
    }
}

const _: () = assert!(std::mem::size_of::<PinInfo>() == 272);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FilterInfo {
    pub ach_name: [u16; MAX_FILTER_NAME],
    pub p_graph: *mut c_void,
}

const _: () = assert!(std::mem::size_of::<FilterInfo>() == 264);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AmSample2Properties {
    pub cb_data: u32,
    pub dw_type_specific_flags: u32,
    pub dw_sample_flags: u32,
    pub l_actual: i32,
    pub t_start: i64,
    pub t_stop: i64,
    pub dw_stream_id: u32,
    pub p_media_type: *mut AmMediaType,
    pub pb_buffer: *mut u8,
    pub cb_buffer: i32,
}

const _: () = assert!(std::mem::size_of::<AmSample2Properties>() == 64);

// ---------------------------------------------------------------------------
// Alignment-safe UTF-16 & CoTaskMem helpers
// ---------------------------------------------------------------------------

pub fn encode_fixed_wide<const N: usize>(s: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    let max_chars = N.saturating_sub(1);
    for (dst, ch) in buf.iter_mut().take(max_chars).zip(s.encode_utf16()) {
        *dst = ch;
    }
    buf
}

pub unsafe fn alloc_cotask_wide(s: &str) -> *mut u16 {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    let p = CoTaskMemAlloc(bytes) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p, bytes);
    p as *mut u16
}

pub unsafe fn write_wide_z(dst: *mut u16, cap: usize, s: &str) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let wide: Vec<u16> = s.encode_utf16().collect();
    let copy_len = wide.len().min(cap - 1);
    for (i, &u) in wide.iter().take(copy_len).enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    std::ptr::write_unaligned(dst.add(copy_len), 0);
    copy_len
}

pub unsafe fn write_ansi_z(dst: *mut u8, cap: usize, s: &str) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let bytes = crate::strings::encode_cp(1252, s);
    let copy_len = bytes.len().min(cap - 1);
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, copy_len);
    }
    std::ptr::write_unaligned(dst.add(copy_len), 0);
    copy_len
}

/// Invoke a COM vtable `slot` taking `(this, f64) -> HRESULT` safely across x86_64 and aarch64.
pub unsafe fn com_call_slot_f64(obj: *mut c_void, slot: usize, val: f64) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return E_NOTIMPL;
    }
    let bits = val.to_bits();
    crate::call_guest8_xmm(
        method,
        obj as u64,
        bits,
        0,
        0,
        0,
        0,
        0,
        0,
        [0, bits as u128, 0, 0],
    )
    .0 as HRESULT
}

/// Standard `IDispatch` slots (3..6) for dual DirectShow interfaces that expose no typelib.
pub unsafe extern "win64" fn dispatch_get_type_info_count(
    this: *mut c_void,
    pctinfo: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

pub unsafe extern "win64" fn dispatch_get_type_info(
    this: *mut c_void,
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn dispatch_get_ids_of_names(
    this: *mut c_void,
    _riid: *const Guid,
    _names: *const *const u16,
    _cnames: u32,
    _lcid: u32,
    _dispids: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    DISP_E_UNKNOWNNAME
}

pub unsafe extern "win64" fn dispatch_invoke(
    this: *mut c_void,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut c_void,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// Lightweight RIFF/AVI and RIFF/WAVE media metadata inspector
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct MediaFileProbe {
    pub is_avi: bool,
    pub is_wave: bool,
    pub has_video: bool,
    pub has_audio: bool,
    pub width: i32,
    pub height: i32,
    pub total_frames: u32,
    pub microsec_per_frame: u32,
    pub duration_100ns: i64,
    pub bitrate: i32,
    pub audio_channels: u16,
    pub audio_sample_rate: u32,
    pub audio_bits_per_sample: u16,
    pub audio_avg_bytes_per_sec: u32,
    pub audio_block_align: u16,
    pub audio_format_tag: u16,
    pub video_bmi: Vec<u8>,
    pub wave_fmt: Vec<u8>,
}

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn le_i32(b: &[u8], off: usize) -> Option<i32> {
    let s = b.get(off..off + 4)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Inspect a host file's header (up to 64 KiB) for RIFF/AVI or RIFF/WAVE metadata.
pub fn probe_media_file(host_path: &Path) -> Option<MediaFileProbe> {
    use std::io::Read;
    let mut f = std::fs::File::open(host_path).ok()?;
    let file_len = f.metadata().ok().map(|m| m.len()).unwrap_or(0);
    let mut buf = vec![0u8; (file_len as usize).min(64 * 1024)];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(probe_media_bytes(&buf, file_len))
}

pub fn probe_media_bytes(buf: &[u8], file_len: u64) -> MediaFileProbe {
    let mut info = MediaFileProbe::default();
    if buf.len() < 12 || &buf[0..4] != b"RIFF" {
        return info;
    }
    let form = &buf[8..12];
    if form == b"AVI " {
        info.is_avi = true;
        let mut pos = 12usize;
        while pos + 8 <= buf.len() {
            let id = &buf[pos..pos + 4];
            let sz = le_u32(buf, pos + 4).unwrap_or(0) as usize;
            let start = pos + 8;
            let end = start.saturating_add(sz).min(buf.len());
            let payload = &buf[start..end];
            if id == b"LIST" && payload.len() >= 4 && &payload[0..4] == b"hdrl" {
                parse_avi_hdrl(&payload[4..], &mut info);
                break;
            }
            if start.saturating_add(sz) > buf.len() {
                break;
            }
            pos = start + sz + (sz & 1);
        }
        if info.total_frames > 0 && info.microsec_per_frame > 0 {
            info.duration_100ns =
                (info.total_frames as i64).saturating_mul(info.microsec_per_frame as i64) * 10;
        }
        if info.duration_100ns > 0 && file_len > 0 {
            let secs = (info.duration_100ns as f64) / 10_000_000.0;
            info.bitrate = ((file_len as f64 * 8.0) / secs).min(i32::MAX as f64) as i32;
        }
    } else if form == b"WAVE" {
        info.is_wave = true;
        info.has_audio = true;
        let mut data_bytes = 0u64;
        let mut pos = 12usize;
        while pos + 8 <= buf.len() {
            let id = &buf[pos..pos + 4];
            let sz = le_u32(buf, pos + 4).unwrap_or(0) as usize;
            let start = pos + 8;
            if id == b"fmt " && start + 16 <= buf.len() {
                let end = start.saturating_add(sz).min(buf.len());
                let payload = &buf[start..end];
                info.audio_format_tag = le_u16(payload, 0).unwrap_or(1);
                info.audio_channels = le_u16(payload, 2).unwrap_or(2);
                info.audio_sample_rate = le_u32(payload, 4).unwrap_or(44_100);
                info.audio_avg_bytes_per_sec = le_u32(payload, 8).unwrap_or(0);
                info.audio_block_align = le_u16(payload, 12).unwrap_or(0);
                info.audio_bits_per_sample = le_u16(payload, 14).unwrap_or(16);
                info.wave_fmt = payload.to_vec();
            } else if id == b"data" {
                data_bytes = sz as u64;
                break;
            }
            if start.saturating_add(sz) > buf.len() {
                break;
            }
            pos = start + sz + (sz & 1);
        }
        if info.audio_avg_bytes_per_sec > 0 && data_bytes > 0 {
            info.duration_100ns =
                ((data_bytes as u128 * 10_000_000u128) / info.audio_avg_bytes_per_sec as u128)
                    .min(i64::MAX as u128) as i64;
            info.bitrate = (info.audio_avg_bytes_per_sec.saturating_mul(8)) as i32;
        }
    }
    info
}

fn parse_avi_hdrl(body: &[u8], info: &mut MediaFileProbe) {
    let mut pos = 0usize;
    while pos + 8 <= body.len() {
        let id = &body[pos..pos + 4];
        let sz = le_u32(body, pos + 4).unwrap_or(0) as usize;
        let start = pos + 8;
        let end = start.saturating_add(sz).min(body.len());
        let payload = &body[start..end];
        if id == b"avih" && payload.len() >= 40 {
            info.microsec_per_frame = le_u32(payload, 0).unwrap_or(33_333);
            info.total_frames = le_u32(payload, 16).unwrap_or(0);
            info.width = le_i32(payload, 32).unwrap_or(0);
            info.height = le_i32(payload, 36).unwrap_or(0);
            if info.width > 0 && info.height > 0 {
                info.has_video = true;
            }
        } else if id == b"LIST" && payload.len() >= 4 && &payload[0..4] == b"strl" {
            parse_avi_strl(&payload[4..], info);
        }
        if start.saturating_add(sz) > body.len() {
            break;
        }
        pos = start + sz + (sz & 1);
    }
}

fn parse_avi_strl(body: &[u8], info: &mut MediaFileProbe) {
    let mut stream_type = [0u8; 4];
    let mut pos = 0usize;
    while pos + 8 <= body.len() {
        let id = &body[pos..pos + 4];
        let sz = le_u32(body, pos + 4).unwrap_or(0) as usize;
        let start = pos + 8;
        let end = start.saturating_add(sz).min(body.len());
        let payload = &body[start..end];
        if id == b"strh" && payload.len() >= 36 {
            stream_type.copy_from_slice(&payload[0..4]);
            if &stream_type == b"vids" {
                info.has_video = true;
                let scale = le_u32(payload, 20).unwrap_or(0);
                let rate = le_u32(payload, 24).unwrap_or(0);
                let len = le_u32(payload, 32).unwrap_or(0);
                if info.microsec_per_frame == 0 && scale > 0 && rate > 0 {
                    info.microsec_per_frame =
                        ((scale as u64 * 1_000_000) / rate as u64).max(1) as u32;
                }
                if info.total_frames == 0 && len > 0 {
                    info.total_frames = len;
                }
            } else if &stream_type == b"auds" {
                info.has_audio = true;
            }
        } else if id == b"strf" {
            if &stream_type == b"vids" && payload.len() >= 40 {
                info.video_bmi = payload.to_vec();
                if info.width == 0 {
                    info.width = le_i32(payload, 4).unwrap_or(0).abs();
                }
                if info.height == 0 {
                    info.height = le_i32(payload, 8).unwrap_or(0).abs();
                }
            } else if &stream_type == b"auds" && payload.len() >= 16 {
                info.audio_format_tag = le_u16(payload, 0).unwrap_or(1);
                info.audio_channels = le_u16(payload, 2).unwrap_or(2);
                info.audio_sample_rate = le_u32(payload, 4).unwrap_or(44_100);
                info.audio_avg_bytes_per_sec = le_u32(payload, 8).unwrap_or(0);
                info.audio_block_align = le_u16(payload, 12).unwrap_or(0);
                info.audio_bits_per_sample = le_u16(payload, 14).unwrap_or(16);
                info.wave_fmt = payload.to_vec();
            }
        }
        if start.saturating_add(sz) > body.len() {
            break;
        }
        pos = start + sz + (sz & 1);
    }
}
