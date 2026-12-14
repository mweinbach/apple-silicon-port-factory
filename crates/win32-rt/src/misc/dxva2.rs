// Ported from Wine 11.23 dlls/dxva2/ (LGPL-2.1-or-later)
//! dxva2.dll: DirectX Video Acceleration 2 (`IDirect3DDeviceManager9`,
//! `IDirectXVideoProcessorService`, `IDirectXVideoDecoderService`,
//! `IDirectXVideoProcessor`) and Physical Monitor Enumeration / Monitor
//! Configuration (high-level & low-level DDC/CI VCP) backed by `macos::display`
//! and `user32::monitor`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_call_slot, com_release, guid, name_iid,
    qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
    IID_IUnknown,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::teb::set_last_error;
use crate::types::err::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
};
use crate::types::*;
use crate::user32::{monitor as u32mon, RECT};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// GUIDs & Constants (<dxva2api.idl>, <*monitorconfigurationapi.h>)
// ---------------------------------------------------------------------------

pub const IID_IDirect3DDeviceManager9: Guid = guid("a0cade0f-06d5-4cf4-a1c7-f3cdd725aa75");
pub const IID_IDirectXVideoAccelerationService: Guid =
    guid("fc51a550-d5e7-11d9-af55-00054e43ff02");
pub const IID_IDirectXVideoDecoderService: Guid = guid("fc51a551-d5e7-11d9-af55-00054e43ff02");
pub const IID_IDirectXVideoProcessorService: Guid = guid("fc51a552-d5e7-11d9-af55-00054e43ff02");
pub const IID_IDirectXVideoDecoder: Guid = guid("f2b0810a-fd00-43c9-918c-df94e2d8ef7d");
pub const IID_IDirectXVideoProcessor: Guid = guid("8c3a39f0-916e-4690-804f-4c8001355d25");
pub const IID_IDirectXVideoMemoryConfiguration: Guid =
    guid("b7f916dd-db3b-49c1-84d7-e45ef99ec726");

pub const DXVA2_VideoProcProgressiveDevice: Guid = guid("5a54a0c9-c7ec-4bd9-8ede-f3c75dc4393b");
pub const DXVA2_VideoProcSoftwareDevice: Guid = guid("4553d47f-ee7e-4e3f-9475-dbf1376c4810");
pub const DXVA2_ModeH264_E: Guid = guid("1b81be68-a0c7-11d3-b984-00c04f2e73c5");
pub const DXVA2_ModeHEVC_VLD_Main: Guid = guid("5b11d51b-2f4c-4452-bcc3-09f2a1160cc0");
pub const DXVA2_ModeVP9_VLD_Profile0: Guid = guid("463707f8-a1d0-4585-876d-83aa6d60b89e");
pub const DXVA2_NoEncrypt: Guid = guid("1b81bed0-a0c7-11d3-b984-00c04f2e73c5");

pub const DXVA2_E_NOT_INITIALIZED: HRESULT = 0x8004_1000u32 as i32;
pub const DXVA2_E_NEW_VIDEO_DEVICE: HRESULT = 0x8004_1001u32 as i32;
pub const DXVA2_E_VIDEO_DEVICE_LOCKED: HRESULT = 0x8004_1002u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

const D3DFMT_A8R8G8B8: u32 = 21;
const D3DFMT_X8R8G8B8: u32 = 22;
const D3DFMT_A8P8: u32 = 40;
const D3DFMT_YUY2: u32 = u32::from_le_bytes(*b"YUY2");
const D3DFMT_NV12: u32 = u32::from_le_bytes(*b"NV12");
const D3DPOOL_DEFAULT: u32 = 0;
const D3DPOOL_SYSTEMMEM: u32 = 2;

const DXVA2_VPDEV_HARDWARE: u32 = 0x0001;
const DXVA2_VPDEV_SOFTWARE: u32 = 0x0004;

const DXVA2_PROCAMP_BRIGHTNESS: u32 = 0x0001;
const DXVA2_PROCAMP_CONTRAST: u32 = 0x0002;
const DXVA2_PROCAMP_HUE: u32 = 0x0004;
const DXVA2_PROCAMP_SATURATION: u32 = 0x0008;
const DXVA2_PROCAMP_MASK: u32 = 0x000F;

const DXVA2_VIDEOPROCESS_YUV2RGB: u32 = 0x0001;
const DXVA2_VIDEOPROCESS_STRETCHX: u32 = 0x0002;
const DXVA2_VIDEOPROCESS_STRETCHY: u32 = 0x0004;
const DXVA2_VIDEOPROCESS_SUBRECTS: u32 = 0x0010;
const DXVA2_VIDEOPROCESS_SUBSTREAMS: u32 = 0x0020;
const DXVA2_VIDEOPROCESS_SUBSTREAMS_EXT: u32 = 0x0040;
const DXVA2_VIDEOPROCESS_YUV2RGB_EXT: u32 = 0x0080;
const DXVA2_VIDEOPROCESS_PLANAR_ALPHA: u32 = 0x1000;

// Monitor capabilities flags (<highlevelmonitorconfigurationapi.h>)
pub const MC_CAPS_MONITOR_TECHNOLOGY_TYPE: u32 = 0x0000_0001;
pub const MC_CAPS_BRIGHTNESS: u32 = 0x0000_0002;
pub const MC_CAPS_CONTRAST: u32 = 0x0000_0004;
pub const MC_CAPS_COLOR_TEMPERATURE: u32 = 0x0000_0008;
pub const MC_CAPS_RED_GREEN_BLUE_GAIN: u32 = 0x0000_0010;
pub const MC_CAPS_RED_GREEN_BLUE_DRIVE: u32 = 0x0000_0020;
pub const MC_CAPS_DISPLAY_AREA_POSITION: u32 = 0x0000_0080;
pub const MC_CAPS_DISPLAY_AREA_SIZE: u32 = 0x0000_0100;
pub const MC_CAPS_RESTORE_FACTORY_DEFAULTS: u32 = 0x0000_0400;
pub const MC_CAPS_RESTORE_FACTORY_COLOR_DEFAULTS: u32 = 0x0000_0800;

pub const MC_SUPPORTED_COLOR_TEMPERATURE_5000K: u32 = 0x0000_0002;
pub const MC_SUPPORTED_COLOR_TEMPERATURE_6500K: u32 = 0x0000_0004;
pub const MC_SUPPORTED_COLOR_TEMPERATURE_7500K: u32 = 0x0000_0008;
pub const MC_SUPPORTED_COLOR_TEMPERATURE_9300K: u32 = 0x0000_0020;

pub const MC_COLOR_TEMPERATURE_5000K: u32 = 2;
pub const MC_COLOR_TEMPERATURE_6500K: u32 = 3;
pub const MC_COLOR_TEMPERATURE_7500K: u32 = 4;
pub const MC_COLOR_TEMPERATURE_9300K: u32 = 6;

const MC_HORIZONTAL_POSITION: u32 = 0;
const MC_VERTICAL_POSITION: u32 = 1;
const MC_WIDTH: u32 = 0;
const MC_HEIGHT: u32 = 1;
const MC_RED_DRIVE: u32 = 0;
const MC_GREEN_DRIVE: u32 = 1;
const MC_BLUE_DRIVE: u32 = 2;
const MC_RED_GAIN: u32 = 0;
const MC_GREEN_GAIN: u32 = 1;
const MC_BLUE_GAIN: u32 = 2;
const MC_THIN_FILM_TRANSISTOR: u32 = 2;
const MC_SET_PARAMETER: u32 = 1;

// Standard VESA MCCS VCP codes
const VCP_BRIGHTNESS: u8 = 0x10;
const VCP_CONTRAST: u8 = 0x12;
const VCP_COLOR_PRESET: u8 = 0x14;
const VCP_RED_GAIN: u8 = 0x16;
const VCP_GREEN_GAIN: u8 = 0x18;
const VCP_BLUE_GAIN: u8 = 0x1A;
const VCP_H_POS: u8 = 0x20;
const VCP_H_SIZE: u8 = 0x22;
const VCP_V_POS: u8 = 0x30;
const VCP_V_SIZE: u8 = 0x32;
const VCP_INPUT_SOURCE: u8 = 0x60;
const VCP_AUDIO_VOLUME: u8 = 0x62;
const VCP_RED_DRIVE: u8 = 0x6C;
const VCP_GREEN_DRIVE: u8 = 0x6E;
const VCP_BLUE_DRIVE: u8 = 0x70;
const VCP_VERSION: u8 = 0xDF;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DXVA2_Frequency {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DXVA2_VideoDesc {
    pub sample_width: u32,
    pub sample_height: u32,
    pub sample_format: u32,
    pub format: u32,
    pub input_sample_freq: DXVA2_Frequency,
    pub output_frame_freq: DXVA2_Frequency,
    pub uab_protection_level: u32,
    pub reserved: u32,
}
const _: () = assert!(std::mem::size_of::<DXVA2_VideoDesc>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DXVA2_VideoProcessorCaps {
    pub device_caps: u32,
    pub input_pool: u32,
    pub num_forward_ref_samples: u32,
    pub num_backward_ref_samples: u32,
    pub reserved: u32,
    pub deinterlace_technology: u32,
    pub proc_amp_control_caps: u32,
    pub video_processor_operations: u32,
    pub noise_filter_technology: u32,
    pub detail_filter_technology: u32,
}
const _: () = assert!(std::mem::size_of::<DXVA2_VideoProcessorCaps>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DXVA2_Fixed32 {
    pub fraction: u16,
    pub value: i16,
}
const _: () = assert!(std::mem::size_of::<DXVA2_Fixed32>() == 4);

impl DXVA2_Fixed32 {
    const fn from_int(v: i16) -> Self {
        Self { fraction: 0, value: v }
    }
    const fn from_parts(value: i16, fraction: u16) -> Self {
        Self { fraction, value }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DXVA2_ValueRange {
    pub min_value: DXVA2_Fixed32,
    pub max_value: DXVA2_Fixed32,
    pub default_value: DXVA2_Fixed32,
    pub step_size: DXVA2_Fixed32,
}
const _: () = assert!(std::mem::size_of::<DXVA2_ValueRange>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DXVA2_ConfigPictureDecode {
    pub guid_config_bitstream_encryption: Guid,
    pub guid_config_mb_control_encryption: Guid,
    pub guid_config_resid_diff_encryption: Guid,
    pub config_bitstream_raw: u32,
    pub config_mb_control_raster_order: u32,
    pub config_resid_diff_host: u32,
    pub config_spatial_resid8: u32,
    pub config_resid8_subtraction: u32,
    pub config_spatial_host8_or_9_clipping: u32,
    pub config_spatial_resid_interleaved: u32,
    pub config_intra_resid_unsigned: u32,
    pub config_resid_diff_accelerator: u32,
    pub config_host_inverse_scan: u32,
    pub config_specific_idct: u32,
    pub config_4_grouped_coefs: u32,
    pub config_min_render_target_buff_count: u16,
    pub config_decoder_specific: u16,
}
const _: () = assert!(std::mem::size_of::<DXVA2_ConfigPictureDecode>() == 100);
const _: () = assert!(std::mem::offset_of!(DXVA2_ConfigPictureDecode, config_decoder_specific) == 98);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PHYSICAL_MONITOR {
    pub h_physical_monitor: HANDLE,
    pub sz_physical_monitor_description: [u16; 128],
}
const _: () = assert!(std::mem::size_of::<PHYSICAL_MONITOR>() == 264);

/// Packed Windows SDK `<lowlevelmonitorconfigurationapi.h>` `MC_TIMING_REPORT`.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MC_TIMING_REPORT {
    pub dw_horizontal_frequency_in_hz: u32,
    pub dw_vertical_frequency_in_hz: u32,
    pub b_timing_status_byte: u8,
}
const _: () = assert!(std::mem::size_of::<MC_TIMING_REPORT>() == 9);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (IID_IDirect3DDeviceManager9, "IDirect3DDeviceManager9"),
            (IID_IDirectXVideoAccelerationService, "IDirectXVideoAccelerationService"),
            (IID_IDirectXVideoDecoderService, "IDirectXVideoDecoderService"),
            (IID_IDirectXVideoProcessorService, "IDirectXVideoProcessorService"),
            (IID_IDirectXVideoDecoder, "IDirectXVideoDecoder"),
            (IID_IDirectXVideoProcessor, "IDirectXVideoProcessor"),
            (IID_IDirectXVideoMemoryConfiguration, "IDirectXVideoMemoryConfiguration"),
        ] {
            name_iid(g, n);
        }
    });
}

// ---------------------------------------------------------------------------
// IDirectXVideoProcessor (9 slots)
// ---------------------------------------------------------------------------

const SOFTWARE_CAPS: DXVA2_VideoProcessorCaps = DXVA2_VideoProcessorCaps {
    device_caps: DXVA2_VPDEV_SOFTWARE,
    input_pool: D3DPOOL_SYSTEMMEM,
    num_forward_ref_samples: 0,
    num_backward_ref_samples: 0,
    reserved: 0,
    deinterlace_technology: 0,
    proc_amp_control_caps: DXVA2_PROCAMP_MASK,
    video_processor_operations: DXVA2_VIDEOPROCESS_PLANAR_ALPHA
        | DXVA2_VIDEOPROCESS_YUV2RGB
        | DXVA2_VIDEOPROCESS_STRETCHX
        | DXVA2_VIDEOPROCESS_STRETCHY
        | DXVA2_VIDEOPROCESS_SUBRECTS
        | DXVA2_VIDEOPROCESS_SUBSTREAMS
        | DXVA2_VIDEOPROCESS_SUBSTREAMS_EXT
        | DXVA2_VIDEOPROCESS_YUV2RGB_EXT,
    noise_filter_technology: 0,
    detail_filter_technology: 0,
};

const PROGRESSIVE_CAPS: DXVA2_VideoProcessorCaps = DXVA2_VideoProcessorCaps {
    device_caps: DXVA2_VPDEV_HARDWARE,
    input_pool: D3DPOOL_DEFAULT,
    num_forward_ref_samples: 0,
    num_backward_ref_samples: 0,
    reserved: 0,
    deinterlace_technology: 0,
    proc_amp_control_caps: DXVA2_PROCAMP_MASK,
    video_processor_operations: DXVA2_VIDEOPROCESS_YUV2RGB
        | DXVA2_VIDEOPROCESS_STRETCHX
        | DXVA2_VIDEOPROCESS_STRETCHY,
    noise_filter_technology: 0,
    detail_filter_technology: 0,
};

fn proc_amp_range(cap: u32) -> Result<DXVA2_ValueRange, HRESULT> {
    match cap {
        DXVA2_PROCAMP_BRIGHTNESS => Ok(DXVA2_ValueRange {
            min_value: DXVA2_Fixed32::from_int(-100),
            max_value: DXVA2_Fixed32::from_int(100),
            default_value: DXVA2_Fixed32::from_int(0),
            step_size: DXVA2_Fixed32::from_int(1),
        }),
        DXVA2_PROCAMP_CONTRAST | DXVA2_PROCAMP_SATURATION => Ok(DXVA2_ValueRange {
            min_value: DXVA2_Fixed32::from_int(0),
            max_value: DXVA2_Fixed32::from_int(2),
            default_value: DXVA2_Fixed32::from_int(1),
            step_size: DXVA2_Fixed32::from_parts(0, 655), // ~0.01
        }),
        DXVA2_PROCAMP_HUE => Ok(DXVA2_ValueRange {
            min_value: DXVA2_Fixed32::from_int(-180),
            max_value: DXVA2_Fixed32::from_int(180),
            default_value: DXVA2_Fixed32::from_int(0),
            step_size: DXVA2_Fixed32::from_int(1),
        }),
        _ => Err(E_INVALIDARG),
    }
}

fn filter_property_range(setting: u32) -> Result<DXVA2_ValueRange, HRESULT> {
    if (1..=12).contains(&setting) {
        Ok(DXVA2_ValueRange {
            min_value: DXVA2_Fixed32::from_int(0),
            max_value: DXVA2_Fixed32::from_int(100),
            default_value: DXVA2_Fixed32::from_int(0),
            step_size: DXVA2_Fixed32::from_int(1),
        })
    } else {
        Err(E_INVALIDARG)
    }
}

struct VideoProcessorInner {
    service: ComPtr,
    device: Guid,
    video_desc: DXVA2_VideoDesc,
    rt_format: u32,
    max_substreams: u32,
}

type PVideoProcessor = *mut ComObj<VideoProcessorInner>;

unsafe extern "win64" fn vp_qi(
    this: PVideoProcessor,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectXVideoProcessor])
}

unsafe extern "win64" fn vp_get_service(
    this: PVideoProcessor,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let svc = ComObj::inner(this).service.as_ptr();
    com_call_add_ref(svc);
    out.write_unaligned(svc);
    S_OK
}

unsafe extern "win64" fn vp_get_creation_params(
    this: PVideoProcessor,
    device: *mut Guid,
    video_desc: *mut DXVA2_VideoDesc,
    rt_format: *mut u32,
    max_substreams: *mut u32,
) -> HRESULT {
    if this.is_null()
        || (device.is_null()
            && video_desc.is_null()
            && rt_format.is_null()
            && max_substreams.is_null())
    {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if !device.is_null() {
        device.write_unaligned(inner.device);
    }
    if !video_desc.is_null() {
        video_desc.write_unaligned(inner.video_desc);
    }
    if !rt_format.is_null() {
        rt_format.write_unaligned(inner.rt_format);
    }
    if !max_substreams.is_null() {
        max_substreams.write_unaligned(inner.max_substreams);
    }
    S_OK
}

unsafe extern "win64" fn vp_get_caps(
    this: PVideoProcessor,
    caps: *mut DXVA2_VideoProcessorCaps,
) -> HRESULT {
    if caps.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let dev = ComObj::inner(this).device;
    if dev == DXVA2_VideoProcSoftwareDevice {
        caps.write_unaligned(SOFTWARE_CAPS);
        S_OK
    } else if dev == DXVA2_VideoProcProgressiveDevice {
        caps.write_unaligned(PROGRESSIVE_CAPS);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn vp_get_procamp_range(
    this: PVideoProcessor,
    cap: u32,
    range: *mut DXVA2_ValueRange,
) -> HRESULT {
    if range.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    match proc_amp_range(cap) {
        Ok(r) => {
            range.write_unaligned(r);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn vp_get_filter_range(
    this: PVideoProcessor,
    setting: u32,
    range: *mut DXVA2_ValueRange,
) -> HRESULT {
    if range.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    match filter_property_range(setting) {
        Ok(r) => {
            range.write_unaligned(r);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn vp_video_process_blt(
    this: PVideoProcessor,
    rt: *mut c_void,
    params: *const c_void,
    samples: *const c_void,
    sample_count: u32,
    _complete_handle: *mut HANDLE,
) -> HRESULT {
    if this.is_null() || rt.is_null() || params.is_null() || (sample_count > 0 && samples.is_null())
    {
        return E_INVALIDARG;
    }
    S_OK
}

fn video_processor_vtbl() -> *const usize {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            vp_qi as *const () as usize,
            com_add_ref::<VideoProcessorInner> as *const () as usize,
            com_release::<VideoProcessorInner> as *const () as usize,
            vp_get_service as *const () as usize,
            vp_get_creation_params as *const () as usize,
            vp_get_caps as *const () as usize,
            vp_get_procamp_range as *const () as usize,
            vp_get_filter_range as *const () as usize,
            vp_video_process_blt as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Multi-interface Device Manager (IDirect3DDeviceManager9 + ProcessorService + DecoderService)
// ---------------------------------------------------------------------------

const HANDLE_FLAG_OPEN: u32 = 0x1;
const HANDLE_FLAG_INVALID: u32 = 0x2;

struct DeviceHandleSlot {
    flags: u32,
    state_block: Option<ComPtr>,
}

struct DeviceManagerState {
    device: Option<Arc<ComPtr>>,
    handles: Vec<DeviceHandleSlot>,
    locking_handle: usize,
}

#[repr(C)]
struct DeviceManagerObj {
    vtbl_mgr: *const usize, // offset 0: IDirect3DDeviceManager9 (canonical IUnknown)
    vtbl_vp: *const usize,  // offset 8: IDirectXVideoProcessorService
    vtbl_vd: *const usize,  // offset 16: IDirectXVideoDecoderService
    refs: AtomicU32,
    token: u32,
    state: Mutex<DeviceManagerState>,
    cond: Condvar,
}

static NEXT_RESET_TOKEN: AtomicU32 = AtomicU32::new(0x1000);

impl DeviceManagerObj {
    fn new() -> (*mut Self, u32) {
        let token = NEXT_RESET_TOKEN.fetch_add(1, Ordering::Relaxed);
        let obj = Box::into_raw(Box::new(Self {
            vtbl_mgr: device_manager_vtbl(),
            vtbl_vp: vp_service_vtbl(),
            vtbl_vd: vd_service_vtbl(),
            refs: AtomicU32::new(1),
            token,
            state: Mutex::new(DeviceManagerState {
                device: None,
                handles: Vec::new(),
                locking_handle: 0,
            }),
            cond: Condvar::new(),
        }));
        (obj, token)
    }

    unsafe fn from_mgr(p: *mut c_void) -> *mut Self {
        p as *mut Self
    }
    unsafe fn from_vp(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_vp)) as *mut Self
    }
    unsafe fn from_vd(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_vd)) as *mut Self
    }

    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

fn handle_index(st: &DeviceManagerState, h: HANDLE) -> Result<usize, HRESULT> {
    let raw = h as usize;
    if raw == 0 || raw > st.handles.len() {
        return Err(E_HANDLE);
    }
    Ok(raw - 1)
}

// IDirect3DDeviceManager9 methods (10 slots)
unsafe extern "win64" fn mgr_qi(
    this: *mut c_void,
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
    let obj = DeviceManagerObj::from_mgr(this);
    if iid == IID_IUnknown || iid == IID_IDirect3DDeviceManager9 {
        DeviceManagerObj::add_ref(obj);
        ppv.write_unaligned(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn mgr_add_ref(this: *mut c_void) -> u32 {
    DeviceManagerObj::add_ref(DeviceManagerObj::from_mgr(this))
}

unsafe extern "win64" fn mgr_release(this: *mut c_void) -> u32 {
    DeviceManagerObj::release(DeviceManagerObj::from_mgr(this))
}

unsafe extern "win64" fn mgr_reset_device(
    this: *mut c_void,
    device: *mut c_void,
    token: u32,
) -> HRESULT {
    if this.is_null() || device.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    if token != (*obj).token {
        return E_INVALIDARG;
    }
    let Some(new_dev) = ComPtr::retain(device) else {
        return E_INVALIDARG;
    };
    let old_state = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let mut dropped_blocks = Vec::new();
        if st.device.is_some() {
            for slot in &mut st.handles {
                if let Some(sb) = slot.state_block.take() {
                    dropped_blocks.push(sb);
                }
                slot.flags |= HANDLE_FLAG_INVALID;
            }
            st.locking_handle = 0;
        }
        let prev_dev = st.device.replace(Arc::new(new_dev));
        (prev_dev, dropped_blocks)
    };
    drop(old_state);
    (*obj).cond.notify_all();
    S_OK
}

unsafe extern "win64" fn mgr_open_device_handle(
    this: *mut c_void,
    h_device: *mut HANDLE,
) -> HRESULT {
    if h_device.is_null() {
        return E_POINTER;
    }
    h_device.write_unaligned(std::ptr::null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.device.is_none() {
        return DXVA2_E_NOT_INITIALIZED;
    }
    for (idx, slot) in st.handles.iter_mut().enumerate() {
        if (slot.flags & HANDLE_FLAG_OPEN) == 0 {
            slot.flags = HANDLE_FLAG_OPEN;
            slot.state_block = None;
            h_device.write_unaligned((idx + 1) as HANDLE);
            return S_OK;
        }
    }
    st.handles.push(DeviceHandleSlot { flags: HANDLE_FLAG_OPEN, state_block: None });
    h_device.write_unaligned(st.handles.len() as HANDLE);
    S_OK
}

unsafe extern "win64" fn mgr_close_device_handle(this: *mut c_void, h_device: HANDLE) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    let dropped_sb;
    let hr = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        match handle_index(&st, h_device) {
            Ok(idx) if (st.handles[idx].flags & HANDLE_FLAG_OPEN) != 0 => {
                if st.locking_handle == h_device as usize {
                    st.locking_handle = 0;
                }
                st.handles[idx].flags = 0;
                dropped_sb = st.handles[idx].state_block.take();
                S_OK
            }
            _ => {
                dropped_sb = None;
                E_HANDLE
            }
        }
    };
    drop(dropped_sb);
    (*obj).cond.notify_all();
    hr
}

unsafe extern "win64" fn mgr_test_device(this: *mut c_void, h_device: HANDLE) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    match handle_index(&st, h_device) {
        Ok(idx) => {
            let flags = st.handles[idx].flags;
            if (flags & HANDLE_FLAG_INVALID) != 0 {
                DXVA2_E_NEW_VIDEO_DEVICE
            } else if (flags & HANDLE_FLAG_OPEN) == 0 {
                E_HANDLE
            } else {
                S_OK
            }
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mgr_lock_device(
    this: *mut c_void,
    h_device: HANDLE,
    pp_device: *mut *mut c_void,
    f_block: BOOL,
) -> HRESULT {
    if pp_device.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_device);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.device.is_none() {
        return DXVA2_E_NOT_INITIALIZED;
    }
    let idx = match handle_index(&st, h_device) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if (st.handles[idx].flags & HANDLE_FLAG_OPEN) == 0 {
        return E_HANDLE;
    }
    if (st.handles[idx].flags & HANDLE_FLAG_INVALID) != 0 {
        return DXVA2_E_NEW_VIDEO_DEVICE;
    }
    if st.locking_handle != 0 && f_block == FALSE {
        return DXVA2_E_VIDEO_DEVICE_LOCKED;
    }
    while st.locking_handle != 0 && f_block != FALSE {
        st = (*obj).cond.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    let idx = match handle_index(&st, h_device) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if (st.handles[idx].flags & HANDLE_FLAG_INVALID) != 0 {
        return DXVA2_E_NEW_VIDEO_DEVICE;
    }
    if (st.handles[idx].flags & HANDLE_FLAG_OPEN) == 0 {
        return E_HANDLE;
    }
    let Some(dev) = st.device.clone() else {
        return DXVA2_E_NOT_INITIALIZED;
    };
    let dev_ptr = dev.as_ptr();
    st.locking_handle = h_device as usize;
    drop(st);
    // Keep the cloned `Arc<ComPtr>` alive across `AddRef` so a concurrent `ResetDevice`
    // cannot release the last COM reference before the caller's reference is acquired.
    com_call_add_ref(dev_ptr);
    drop(dev);
    pp_device.write_unaligned(dev_ptr);
    S_OK
}

unsafe extern "win64" fn mgr_unlock_device(
    this: *mut c_void,
    h_device: HANDLE,
    _save_state: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    let hr = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if h_device as usize != st.locking_handle || st.locking_handle == 0 {
            E_INVALIDARG
        } else {
            match handle_index(&st, h_device) {
                Ok(_) => {
                    st.locking_handle = 0;
                    S_OK
                }
                Err(e) => e,
            }
        }
    };
    (*obj).cond.notify_all();
    hr
}

unsafe extern "win64" fn mgr_get_video_service(
    this: *mut c_void,
    h_device: HANDLE,
    riid: *const Guid,
    pp_service: *mut *mut c_void,
) -> HRESULT {
    if pp_service.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_service);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_mgr(this);
    {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = match handle_index(&st, h_device) {
            Ok(i) => i,
            Err(hr) => return hr,
        };
        let flags = st.handles[idx].flags;
        if (flags & HANDLE_FLAG_INVALID) != 0 {
            return DXVA2_E_NEW_VIDEO_DEVICE;
        }
        if (flags & HANDLE_FLAG_OPEN) == 0 {
            return E_HANDLE;
        }
    }
    vp_svc_qi(&raw mut (*obj).vtbl_vp as *mut c_void, riid, pp_service)
}

fn device_manager_vtbl() -> *const usize {
    static V: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            mgr_qi as *const () as usize,
            mgr_add_ref as *const () as usize,
            mgr_release as *const () as usize,
            mgr_reset_device as *const () as usize,
            mgr_open_device_handle as *const () as usize,
            mgr_close_device_handle as *const () as usize,
            mgr_test_device as *const () as usize,
            mgr_lock_device as *const () as usize,
            mgr_unlock_device as *const () as usize,
            mgr_get_video_service as *const () as usize,
        ]
    })
}

// IDirectXVideoProcessorService (12 slots)
unsafe extern "win64" fn vp_svc_qi(
    this: *mut c_void,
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
    let obj = DeviceManagerObj::from_vp(this);
    if iid == IID_IDirectXVideoProcessorService
        || iid == IID_IDirectXVideoAccelerationService
        || iid == IID_IUnknown
    {
        DeviceManagerObj::add_ref(obj);
        ppv.write_unaligned(&raw mut (*obj).vtbl_vp as *mut c_void);
        S_OK
    } else if iid == IID_IDirectXVideoDecoderService {
        DeviceManagerObj::add_ref(obj);
        ppv.write_unaligned(&raw mut (*obj).vtbl_vd as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn vp_svc_add_ref(this: *mut c_void) -> u32 {
    DeviceManagerObj::add_ref(DeviceManagerObj::from_vp(this))
}

unsafe extern "win64" fn vp_svc_release(this: *mut c_void) -> u32 {
    DeviceManagerObj::release(DeviceManagerObj::from_vp(this))
}

unsafe extern "win64" fn vp_svc_create_surface(
    this: *mut c_void,
    _width: u32,
    _height: u32,
    backbuffers: u32,
    _format: u32,
    _pool: u32,
    _usage: u32,
    _dxva_type: u32,
    surfaces: *mut *mut c_void,
    _shared_handle: *mut HANDLE,
) -> HRESULT {
    if this.is_null() || surfaces.is_null() || backbuffers == u32::MAX {
        return E_INVALIDARG;
    }
    let obj = DeviceManagerObj::from_vp(this);
    let has_dev = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).device.is_some();
    if !has_dev {
        return DXVA2_E_NOT_INITIALIZED;
    }
    // No native D3D9 offscreen surface allocator in this build; fail honestly without faking surfaces.
    for i in 0..=(backbuffers as usize) {
        surfaces.add(i).write_unaligned(std::ptr::null_mut());
    }
    let _ = com_call_slot;
    E_NOTIMPL
}

unsafe extern "win64" fn vp_svc_register_sw(
    _this: *mut c_void,
    _callbacks: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

fn is_supported_vp_format(fmt: u32, formats: &[u32]) -> bool {
    formats.contains(&fmt)
}

const SW_INPUT_FORMATS: &[u32] = &[D3DFMT_A8R8G8B8, D3DFMT_X8R8G8B8, D3DFMT_YUY2];
const PROG_INPUT_FORMATS: &[u32] = &[D3DFMT_A8R8G8B8, D3DFMT_X8R8G8B8, D3DFMT_YUY2, D3DFMT_NV12];

unsafe extern "win64" fn vp_svc_get_device_guids(
    this: *mut c_void,
    video_desc: *const DXVA2_VideoDesc,
    count: *mut u32,
    guids: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() || video_desc.is_null() || count.is_null() || guids.is_null() {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    guids.write_unaligned(std::ptr::null_mut());
    let desc = video_desc.read_unaligned();
    let mut matched = Vec::new();
    if is_supported_vp_format(desc.format, PROG_INPUT_FORMATS) {
        matched.push(DXVA2_VideoProcProgressiveDevice);
    }
    if is_supported_vp_format(desc.format, SW_INPUT_FORMATS) {
        matched.push(DXVA2_VideoProcSoftwareDevice);
    }
    if matched.is_empty() {
        return E_FAIL;
    }
    let bytes = matched.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in matched.iter().enumerate() {
        mem.add(i).write_unaligned(*g);
    }
    count.write_unaligned(matched.len() as u32);
    guids.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn vp_svc_get_render_targets(
    this: *mut c_void,
    device_guid: *const Guid,
    video_desc: *const DXVA2_VideoDesc,
    count: *mut u32,
    formats: *mut *mut u32,
) -> HRESULT {
    if this.is_null()
        || device_guid.is_null()
        || video_desc.is_null()
        || count.is_null()
        || formats.is_null()
    {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    formats.write_unaligned(std::ptr::null_mut());
    let dev = device_guid.read_unaligned();
    let desc = video_desc.read_unaligned();
    let list: &[u32] = if dev == DXVA2_VideoProcSoftwareDevice {
        if !is_supported_vp_format(desc.format, SW_INPUT_FORMATS) {
            return E_FAIL;
        }
        &[D3DFMT_X8R8G8B8, D3DFMT_A8R8G8B8]
    } else if dev == DXVA2_VideoProcProgressiveDevice {
        if !is_supported_vp_format(desc.format, PROG_INPUT_FORMATS) {
            return E_FAIL;
        }
        &[D3DFMT_X8R8G8B8, D3DFMT_NV12]
    } else {
        return E_NOTIMPL;
    };
    let mem = CoTaskMemAlloc(list.len() * std::mem::size_of::<u32>()) as *mut u32;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &f) in list.iter().enumerate() {
        mem.add(i).write_unaligned(f);
    }
    count.write_unaligned(list.len() as u32);
    formats.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn vp_svc_get_substream_formats(
    this: *mut c_void,
    device_guid: *const Guid,
    video_desc: *const DXVA2_VideoDesc,
    _rt_format: u32,
    count: *mut u32,
    formats: *mut *mut u32,
) -> HRESULT {
    if this.is_null()
        || device_guid.is_null()
        || video_desc.is_null()
        || count.is_null()
        || formats.is_null()
    {
        return E_INVALIDARG;
    }
    let list = [D3DFMT_A8R8G8B8, D3DFMT_A8P8];
    let mem = CoTaskMemAlloc(list.len() * std::mem::size_of::<u32>()) as *mut u32;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &f) in list.iter().enumerate() {
        mem.add(i).write_unaligned(f);
    }
    count.write_unaligned(list.len() as u32);
    formats.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn vp_svc_get_caps(
    this: *mut c_void,
    device_guid: *const Guid,
    _video_desc: *const DXVA2_VideoDesc,
    _rt_format: u32,
    caps: *mut DXVA2_VideoProcessorCaps,
) -> HRESULT {
    if this.is_null() || device_guid.is_null() || caps.is_null() {
        return E_INVALIDARG;
    }
    let dev = device_guid.read_unaligned();
    if dev == DXVA2_VideoProcSoftwareDevice {
        caps.write_unaligned(SOFTWARE_CAPS);
        S_OK
    } else if dev == DXVA2_VideoProcProgressiveDevice {
        caps.write_unaligned(PROGRESSIVE_CAPS);
        S_OK
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn vp_svc_get_procamp_range(
    this: *mut c_void,
    device_guid: *const Guid,
    _video_desc: *const DXVA2_VideoDesc,
    _rt_format: u32,
    cap: u32,
    range: *mut DXVA2_ValueRange,
) -> HRESULT {
    if this.is_null() || device_guid.is_null() || range.is_null() {
        return E_INVALIDARG;
    }
    match proc_amp_range(cap) {
        Ok(r) => {
            range.write_unaligned(r);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn vp_svc_get_filter_range(
    this: *mut c_void,
    device_guid: *const Guid,
    _video_desc: *const DXVA2_VideoDesc,
    _rt_format: u32,
    setting: u32,
    range: *mut DXVA2_ValueRange,
) -> HRESULT {
    if this.is_null() || device_guid.is_null() || range.is_null() {
        return E_INVALIDARG;
    }
    match filter_property_range(setting) {
        Ok(r) => {
            range.write_unaligned(r);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn vp_svc_create_video_processor(
    this: *mut c_void,
    device_guid: *const Guid,
    video_desc: *const DXVA2_VideoDesc,
    rt_format: u32,
    max_substreams: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() || device_guid.is_null() || video_desc.is_null() || max_substreams >= 16 {
        return E_INVALIDARG;
    }
    let Some(svc) = ComPtr::retain(this) else {
        return E_INVALIDARG;
    };
    let vp = ComObj::new(
        video_processor_vtbl(),
        VideoProcessorInner {
            service: svc,
            device: device_guid.read_unaligned(),
            video_desc: video_desc.read_unaligned(),
            rt_format,
            max_substreams,
        },
    );
    out.write_unaligned(vp as *mut c_void);
    S_OK
}

fn vp_service_vtbl() -> *const usize {
    static V: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            vp_svc_qi as *const () as usize,
            vp_svc_add_ref as *const () as usize,
            vp_svc_release as *const () as usize,
            vp_svc_create_surface as *const () as usize,
            vp_svc_register_sw as *const () as usize,
            vp_svc_get_device_guids as *const () as usize,
            vp_svc_get_render_targets as *const () as usize,
            vp_svc_get_substream_formats as *const () as usize,
            vp_svc_get_caps as *const () as usize,
            vp_svc_get_procamp_range as *const () as usize,
            vp_svc_get_filter_range as *const () as usize,
            vp_svc_create_video_processor as *const () as usize,
        ]
    })
}

// IDirectXVideoDecoderService (8 slots)
unsafe extern "win64" fn vd_svc_qi(
    this: *mut c_void,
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
    let obj = DeviceManagerObj::from_vd(this);
    if iid == IID_IDirectXVideoDecoderService {
        DeviceManagerObj::add_ref(obj);
        ppv.write_unaligned(&raw mut (*obj).vtbl_vd as *mut c_void);
        S_OK
    } else if iid == IID_IDirectXVideoProcessorService
        || iid == IID_IDirectXVideoAccelerationService
        || iid == IID_IUnknown
    {
        // Canonical IUnknown identity shared with `vp_svc_qi`.
        DeviceManagerObj::add_ref(obj);
        ppv.write_unaligned(&raw mut (*obj).vtbl_vp as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn vd_svc_add_ref(this: *mut c_void) -> u32 {
    DeviceManagerObj::add_ref(DeviceManagerObj::from_vd(this))
}

unsafe extern "win64" fn vd_svc_release(this: *mut c_void) -> u32 {
    DeviceManagerObj::release(DeviceManagerObj::from_vd(this))
}

unsafe extern "win64" fn vd_svc_create_surface(
    _this: *mut c_void,
    _w: u32,
    _h: u32,
    _backbuffers: u32,
    _format: u32,
    _pool: u32,
    _usage: u32,
    _dxva_type: u32,
    _surfaces: *mut *mut c_void,
    _shared_handle: *mut HANDLE,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn vd_svc_get_decoder_guids(
    this: *mut c_void,
    count: *mut u32,
    guids: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() || count.is_null() || guids.is_null() {
        return E_INVALIDARG;
    }
    let list = [DXVA2_ModeH264_E, DXVA2_ModeHEVC_VLD_Main, DXVA2_ModeVP9_VLD_Profile0];
    let mem = CoTaskMemAlloc(list.len() * std::mem::size_of::<Guid>()) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        mem.add(i).write_unaligned(*g);
    }
    count.write_unaligned(list.len() as u32);
    guids.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn vd_svc_get_decoder_rts(
    this: *mut c_void,
    guid_ptr: *const Guid,
    count: *mut u32,
    formats: *mut *mut u32,
) -> HRESULT {
    if this.is_null() || guid_ptr.is_null() || count.is_null() || formats.is_null() {
        return E_INVALIDARG;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<u32>()) as *mut u32;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    mem.write_unaligned(D3DFMT_NV12);
    count.write_unaligned(1);
    formats.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn vd_svc_get_decoder_configs(
    this: *mut c_void,
    guid_ptr: *const Guid,
    video_desc: *const DXVA2_VideoDesc,
    _reserved: *mut c_void,
    count: *mut u32,
    configs: *mut *mut DXVA2_ConfigPictureDecode,
) -> HRESULT {
    if this.is_null()
        || guid_ptr.is_null()
        || video_desc.is_null()
        || count.is_null()
        || configs.is_null()
    {
        return E_INVALIDARG;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<DXVA2_ConfigPictureDecode>())
        as *mut DXVA2_ConfigPictureDecode;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    mem.write_unaligned(DXVA2_ConfigPictureDecode {
        guid_config_bitstream_encryption: DXVA2_NoEncrypt,
        guid_config_mb_control_encryption: DXVA2_NoEncrypt,
        guid_config_resid_diff_encryption: DXVA2_NoEncrypt,
        config_bitstream_raw: 2,
        config_mb_control_raster_order: 0,
        config_resid_diff_host: 0,
        config_spatial_resid8: 0,
        config_resid8_subtraction: 0,
        config_spatial_host8_or_9_clipping: 0,
        config_spatial_resid_interleaved: 0,
        config_intra_resid_unsigned: 0,
        config_resid_diff_accelerator: 0,
        config_host_inverse_scan: 0,
        config_specific_idct: 0,
        config_4_grouped_coefs: 0,
        config_min_render_target_buff_count: 4,
        config_decoder_specific: 0,
    });
    count.write_unaligned(1);
    configs.write_unaligned(mem);
    S_OK
}

unsafe extern "win64" fn vd_svc_create_video_decoder(
    _this: *mut c_void,
    _guid: *const Guid,
    _desc: *const DXVA2_VideoDesc,
    _config: *const DXVA2_ConfigPictureDecode,
    _rts: *mut *mut c_void,
    _num_surfaces: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

fn vd_service_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            vd_svc_qi as *const () as usize,
            vd_svc_add_ref as *const () as usize,
            vd_svc_release as *const () as usize,
            vd_svc_create_surface as *const () as usize,
            vd_svc_get_decoder_guids as *const () as usize,
            vd_svc_get_decoder_rts as *const () as usize,
            vd_svc_get_decoder_configs as *const () as usize,
            vd_svc_create_video_decoder as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Physical Monitor Registry & DDC/CI Monitor Configuration State
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PhysicalMonitorState {
    display_id: u32,
    description: String,
    refresh_hz: u32,
    height_px: u32,
    brightness: u32,
    contrast: u32,
    color_temp: u32,
    h_pos: u32,
    v_pos: u32,
    h_size: u32,
    v_size: u32,
    rgb_gain: [u32; 3],
    rgb_drive: [u32; 3],
    vcp_custom: HashMap<u8, (u32, u32)>,
}

impl PhysicalMonitorState {
    fn new(display_id: u32, description: String, refresh_hz: u32, rect: RECT) -> Self {
        Self {
            display_id,
            description,
            refresh_hz: refresh_hz.max(1),
            height_px: rect.height().max(1) as u32,
            brightness: 75,
            contrast: 50,
            color_temp: MC_COLOR_TEMPERATURE_6500K,
            h_pos: 50,
            v_pos: 50,
            h_size: 50,
            v_size: 50,
            rgb_gain: [50, 50, 50],
            rgb_drive: [50, 50, 50],
            vcp_custom: HashMap::new(),
        }
    }

    fn restore_color_defaults(&mut self) {
        self.brightness = 75;
        self.contrast = 50;
        self.color_temp = MC_COLOR_TEMPERATURE_6500K;
        self.rgb_gain = [50, 50, 50];
        self.rgb_drive = [50, 50, 50];
    }

    fn restore_all_defaults(&mut self) {
        self.restore_color_defaults();
        self.h_pos = 50;
        self.v_pos = 50;
        self.h_size = 50;
        self.v_size = 50;
    }

    fn capabilities_string(&self) -> String {
        let model: String = self
            .description
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
            .take(32)
            .collect();
        let model = if model.is_empty() { "AppleDisplay" } else { model.as_str() };
        format!(
            "(prot(monitor)type(LCD)model({model})cmds(01 02 03 07 0C E3 F3)vcp(10 12 14(04 05 06 08) 16 18 1A 20 22 30 32 60 62 6C 6E 70 DF)mswhql(1)mccs_ver(2.1))"
        )
    }

    fn get_vcp(&self, code: u8) -> Option<(u32, u32)> {
        match code {
            VCP_BRIGHTNESS => Some((self.brightness, 100)),
            VCP_CONTRAST => Some((self.contrast, 100)),
            VCP_COLOR_PRESET => {
                let v = match self.color_temp {
                    MC_COLOR_TEMPERATURE_5000K => 0x04,
                    MC_COLOR_TEMPERATURE_6500K => 0x05,
                    MC_COLOR_TEMPERATURE_7500K => 0x06,
                    MC_COLOR_TEMPERATURE_9300K => 0x08,
                    _ => 0x05,
                };
                Some((v, 0x0B))
            }
            VCP_RED_GAIN => Some((self.rgb_gain[0], 100)),
            VCP_GREEN_GAIN => Some((self.rgb_gain[1], 100)),
            VCP_BLUE_GAIN => Some((self.rgb_gain[2], 100)),
            VCP_H_POS => Some((self.h_pos, 100)),
            VCP_H_SIZE => Some((self.h_size, 100)),
            VCP_V_POS => Some((self.v_pos, 100)),
            VCP_V_SIZE => Some((self.v_size, 100)),
            VCP_INPUT_SOURCE => Some((0x0F, 0x12)), // DisplayPort-1
            VCP_AUDIO_VOLUME => Some((50, 100)),
            VCP_RED_DRIVE => Some((self.rgb_drive[0], 100)),
            VCP_GREEN_DRIVE => Some((self.rgb_drive[1], 100)),
            VCP_BLUE_DRIVE => Some((self.rgb_drive[2], 100)),
            VCP_VERSION => Some((0x0201, 0xFFFF)),
            _ => self.vcp_custom.get(&code).copied(),
        }
    }

    fn set_vcp(&mut self, code: u8, val: u32) -> bool {
        match code {
            VCP_BRIGHTNESS if val <= 100 => {
                self.brightness = val;
                true
            }
            VCP_CONTRAST if val <= 100 => {
                self.contrast = val;
                true
            }
            VCP_COLOR_PRESET => {
                self.color_temp = match val {
                    0x04 => MC_COLOR_TEMPERATURE_5000K,
                    0x05 => MC_COLOR_TEMPERATURE_6500K,
                    0x06 => MC_COLOR_TEMPERATURE_7500K,
                    0x08 => MC_COLOR_TEMPERATURE_9300K,
                    _ => return false,
                };
                true
            }
            VCP_RED_GAIN if val <= 100 => {
                self.rgb_gain[0] = val;
                true
            }
            VCP_GREEN_GAIN if val <= 100 => {
                self.rgb_gain[1] = val;
                true
            }
            VCP_BLUE_GAIN if val <= 100 => {
                self.rgb_gain[2] = val;
                true
            }
            VCP_H_POS if val <= 100 => {
                self.h_pos = val;
                true
            }
            VCP_H_SIZE if val <= 100 => {
                self.h_size = val;
                true
            }
            VCP_V_POS if val <= 100 => {
                self.v_pos = val;
                true
            }
            VCP_V_SIZE if val <= 100 => {
                self.v_size = val;
                true
            }
            VCP_RED_DRIVE if val <= 100 => {
                self.rgb_drive[0] = val;
                true
            }
            VCP_GREEN_DRIVE if val <= 100 => {
                self.rgb_drive[1] = val;
                true
            }
            VCP_BLUE_DRIVE if val <= 100 => {
                self.rgb_drive[2] = val;
                true
            }
            VCP_BRIGHTNESS
            | VCP_CONTRAST
            | VCP_RED_GAIN
            | VCP_GREEN_GAIN
            | VCP_BLUE_GAIN
            | VCP_H_POS
            | VCP_H_SIZE
            | VCP_V_POS
            | VCP_V_SIZE
            | VCP_RED_DRIVE
            | VCP_GREEN_DRIVE
            | VCP_BLUE_DRIVE => false,
            _ => {
                self.vcp_custom.insert(code, (val, val.max(100)));
                true
            }
        }
    }
}

static PHYSICAL_MONITORS: OnceLock<Mutex<HashMap<usize, PhysicalMonitorState>>> = OnceLock::new();
static NEXT_PHYS_MON: AtomicUsize = AtomicUsize::new(0x5000_0000);

fn phys_monitors() -> &'static Mutex<HashMap<usize, PhysicalMonitorState>> {
    PHYSICAL_MONITORS.get_or_init(|| Mutex::new(HashMap::new()))
}

// Simulate monitor nonvolatile storage for the guest process. Independent
// handles open with the last saved settings, not another handle's edits.
fn saved_settings() -> &'static Mutex<HashMap<u32, PhysicalMonitorState>> {
    static SAVED: OnceLock<Mutex<HashMap<u32, PhysicalMonitorState>>> = OnceLock::new();
    SAVED.get_or_init(Default::default)
}

fn lookup_display_for_hmonitor(hmonitor: HANDLE) -> Option<crate::macos::display::Monitor> {
    let h = hmonitor as usize;
    if h == 0 {
        return None;
    }
    let ms = crate::macos::display::monitors();
    for m in &ms {
        if u32mon::hmonitor_for_id(m.id) == h {
            return Some(m.clone());
        }
    }
    // Check if the caller passed a valid HMONITOR recognized by user32::monitor.
    if u32mon::dpi_for_monitor(h).is_some() {
        return ms.iter().find(|m| m.primary).or_else(|| ms.first()).cloned();
    }
    None
}

fn allocate_physical_monitor(m: &crate::macos::display::Monitor) -> (HANDLE, String) {
    let handle = NEXT_PHYS_MON.fetch_add(0x10, Ordering::Relaxed) as HANDLE;
    let desc = if m.name.is_empty() {
        "Generic PnP Monitor".to_string()
    } else {
        m.name.clone()
    };
    let mut state = saved_settings()
        .lock().unwrap_or_else(|e| e.into_inner())
        .get(&m.id).filter(|st| st.description == desc).cloned()
        .unwrap_or_else(|| PhysicalMonitorState::new(m.id, desc.clone(), m.refresh_hz, m.rect));
    // A display mode change does not restore the previous geometry.
    state.refresh_hz = m.refresh_hz.max(1);
    state.height_px = m.rect.height().max(1) as u32;
    phys_monitors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle as usize, state);
    (handle, desc)
}

unsafe fn write_physical_monitor(dst: *mut PHYSICAL_MONITOR, handle: HANDLE, desc: &str) {
    let mut pm = PHYSICAL_MONITOR {
        h_physical_monitor: handle,
        sz_physical_monitor_description: [0u16; 128],
    };
    let mut i = 0usize;
    for u in desc.encode_utf16().take(127) {
        pm.sz_physical_monitor_description[i] = u;
        i += 1;
    }
    pm.sz_physical_monitor_description[i] = 0;
    dst.write_unaligned(pm);
}

// ---------------------------------------------------------------------------
// Exported Win64 Entry Points (`dxva2.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DXVA2CreateDirect3DDeviceManager9(
    reset_token: *mut u32,
    manager: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if manager.is_null() || reset_token.is_null() {
        return E_POINTER;
    }
    write_null_out(manager);
    let (obj, token) = DeviceManagerObj::new();
    reset_token.write_unaligned(token);
    manager.write_unaligned(obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DXVA2CreateVideoService(
    device: *mut c_void,
    riid: *const Guid,
    pp_service: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if pp_service.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_service);
    if device.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let mut token = 0u32;
    let mut mgr: *mut c_void = std::ptr::null_mut();
    let hr = DXVA2CreateDirect3DDeviceManager9(&mut token, &mut mgr);
    if hr < 0 {
        return hr;
    }
    let hr = mgr_reset_device(mgr, device, token);
    if hr < 0 {
        com_call_release(mgr);
        return hr;
    }
    let mut h_dev: HANDLE = std::ptr::null_mut();
    let hr = mgr_open_device_handle(mgr, &mut h_dev);
    if hr < 0 {
        com_call_release(mgr);
        return hr;
    }
    let hr = mgr_get_video_service(mgr, h_dev, riid, pp_service);
    let _ = mgr_close_device_handle(mgr, h_dev);
    com_call_release(mgr);
    hr
}

pub unsafe extern "win64" fn DXVAHD_CreateDevice(
    _d3d9_device: *mut c_void,
    _desc: *const c_void,
    _usage: u32,
    _plugin: *mut c_void,
    device: *mut *mut c_void,
) -> HRESULT {
    write_null_out(device);
    E_NOTIMPL
}

pub unsafe extern "win64" fn OPMGetVideoOutputsFromHMONITOR(
    _monitor: HANDLE,
    _vos: i32,
    num_outputs: *mut u32,
    outputs: *mut *mut *mut c_void,
) -> HRESULT {
    if !num_outputs.is_null() {
        num_outputs.write_unaligned(0);
    }
    if !outputs.is_null() {
        outputs.write_unaligned(std::ptr::null_mut());
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn OPMGetVideoOutputsFromIDirect3DDevice9Object(
    _device: *mut c_void,
    _vos: i32,
    num_outputs: *mut u32,
    outputs: *mut *mut *mut c_void,
) -> HRESULT {
    if !num_outputs.is_null() {
        num_outputs.write_unaligned(0);
    }
    if !outputs.is_null() {
        outputs.write_unaligned(std::ptr::null_mut());
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetNumberOfPhysicalMonitorsFromHMONITOR(
    hmonitor: HANDLE,
    number: *mut u32,
) -> BOOL {
    if number.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if lookup_display_for_hmonitor(hmonitor).is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    number.write_unaligned(1);
    TRUE
}

pub unsafe extern "win64" fn GetPhysicalMonitorsFromHMONITOR(
    hmonitor: HANDLE,
    array_size: u32,
    array: *mut PHYSICAL_MONITOR,
) -> BOOL {
    if array.is_null() || array_size < 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(m) = lookup_display_for_hmonitor(hmonitor) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let (h, desc) = allocate_physical_monitor(&m);
    write_physical_monitor(array, h, &desc);
    TRUE
}

pub unsafe extern "win64" fn GetNumberOfPhysicalMonitorsFromIDirect3DDevice9(
    device: *mut c_void,
    number: *mut u32,
) -> HRESULT {
    if number.is_null() {
        return E_POINTER;
    }
    if device.is_null() {
        return E_INVALIDARG;
    }
    number.write_unaligned(1);
    S_OK
}

pub unsafe extern "win64" fn GetPhysicalMonitorsFromIDirect3DDevice9(
    device: *mut c_void,
    array_size: u32,
    array: *mut PHYSICAL_MONITOR,
) -> HRESULT {
    if array.is_null() || device.is_null() || array_size < 1 {
        return E_INVALIDARG;
    }
    let ms = crate::macos::display::monitors();
    let Some(m) = ms.iter().find(|m| m.primary).or_else(|| ms.first()) else {
        return E_FAIL;
    };
    let (h, desc) = allocate_physical_monitor(m);
    write_physical_monitor(array, h, &desc);
    S_OK
}

pub unsafe extern "win64" fn DestroyPhysicalMonitor(hmonitor: HANDLE) -> BOOL {
    if hmonitor.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = phys_monitors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hmonitor as usize));
    if removed.is_some() {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn DestroyPhysicalMonitors(
    array_size: u32,
    array: *mut PHYSICAL_MONITOR,
) -> BOOL {
    if array.is_null() || array_size == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut ok = true;
    for i in 0..array_size as usize {
        let pm = array.add(i).read_unaligned();
        if DestroyPhysicalMonitor(pm.h_physical_monitor) == FALSE {
            ok = false;
        }
    }
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn GetMonitorCapabilities(
    hmonitor: HANDLE,
    capabilities: *mut u32,
    color_temperatures: *mut u32,
) -> BOOL {
    if capabilities.is_null() || color_temperatures.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(hmonitor as usize)) {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    capabilities.write_unaligned(
        MC_CAPS_MONITOR_TECHNOLOGY_TYPE
            | MC_CAPS_BRIGHTNESS
            | MC_CAPS_CONTRAST
            | MC_CAPS_COLOR_TEMPERATURE
            | MC_CAPS_RED_GREEN_BLUE_GAIN
            | MC_CAPS_RED_GREEN_BLUE_DRIVE
            | MC_CAPS_DISPLAY_AREA_POSITION
            | MC_CAPS_DISPLAY_AREA_SIZE
            | MC_CAPS_RESTORE_FACTORY_DEFAULTS
            | MC_CAPS_RESTORE_FACTORY_COLOR_DEFAULTS,
    );
    color_temperatures.write_unaligned(
        MC_SUPPORTED_COLOR_TEMPERATURE_5000K
            | MC_SUPPORTED_COLOR_TEMPERATURE_6500K
            | MC_SUPPORTED_COLOR_TEMPERATURE_7500K
            | MC_SUPPORTED_COLOR_TEMPERATURE_9300K,
    );
    TRUE
}

pub unsafe extern "win64" fn GetMonitorBrightness(
    hmonitor: HANDLE,
    min_b: *mut u32,
    cur_b: *mut u32,
    max_b: *mut u32,
) -> BOOL {
    if min_b.is_null() || cur_b.is_null() || max_b.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    min_b.write_unaligned(0);
    cur_b.write_unaligned(st.brightness);
    max_b.write_unaligned(100);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorBrightness(hmonitor: HANDLE, brightness: u32) -> BOOL {
    if brightness > 100 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    st.brightness = brightness;
    TRUE
}

pub unsafe extern "win64" fn GetMonitorContrast(
    hmonitor: HANDLE,
    min_c: *mut u32,
    cur_c: *mut u32,
    max_c: *mut u32,
) -> BOOL {
    if min_c.is_null() || cur_c.is_null() || max_c.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    min_c.write_unaligned(0);
    cur_c.write_unaligned(st.contrast);
    max_c.write_unaligned(100);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorContrast(hmonitor: HANDLE, contrast: u32) -> BOOL {
    if contrast > 100 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    st.contrast = contrast;
    TRUE
}

pub unsafe extern "win64" fn GetMonitorColorTemperature(
    hmonitor: HANDLE,
    temp: *mut u32,
) -> BOOL {
    if temp.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    temp.write_unaligned(st.color_temp);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorColorTemperature(hmonitor: HANDLE, temp: u32) -> BOOL {
    if !matches!(
        temp,
        MC_COLOR_TEMPERATURE_5000K
            | MC_COLOR_TEMPERATURE_6500K
            | MC_COLOR_TEMPERATURE_7500K
            | MC_COLOR_TEMPERATURE_9300K
    ) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    st.color_temp = temp;
    TRUE
}

pub unsafe extern "win64" fn GetMonitorDisplayAreaPosition(
    hmonitor: HANDLE,
    pos_type: u32,
    min_p: *mut u32,
    cur_p: *mut u32,
    max_p: *mut u32,
) -> BOOL {
    if min_p.is_null() || cur_p.is_null() || max_p.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let val = match pos_type {
        MC_HORIZONTAL_POSITION => st.h_pos,
        MC_VERTICAL_POSITION => st.v_pos,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    min_p.write_unaligned(0);
    cur_p.write_unaligned(val);
    max_p.write_unaligned(100);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorDisplayAreaPosition(
    hmonitor: HANDLE,
    pos_type: u32,
    pos: u32,
) -> BOOL {
    if pos > 100 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match pos_type {
        MC_HORIZONTAL_POSITION => st.h_pos = pos,
        MC_VERTICAL_POSITION => st.v_pos = pos,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetMonitorDisplayAreaSize(
    hmonitor: HANDLE,
    size_type: u32,
    min_s: *mut u32,
    cur_s: *mut u32,
    max_s: *mut u32,
) -> BOOL {
    if min_s.is_null() || cur_s.is_null() || max_s.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let val = match size_type {
        MC_WIDTH => st.h_size,
        MC_HEIGHT => st.v_size,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    min_s.write_unaligned(0);
    cur_s.write_unaligned(val);
    max_s.write_unaligned(100);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorDisplayAreaSize(
    hmonitor: HANDLE,
    size_type: u32,
    size: u32,
) -> BOOL {
    if size > 100 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match size_type {
        MC_WIDTH => st.h_size = size,
        MC_HEIGHT => st.v_size = size,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetMonitorRedGreenOrBlueDrive(
    hmonitor: HANDLE,
    drive_type: u32,
    min_d: *mut u32,
    cur_d: *mut u32,
    max_d: *mut u32,
) -> BOOL {
    if min_d.is_null() || cur_d.is_null() || max_d.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let idx = match drive_type {
        MC_RED_DRIVE => 0,
        MC_GREEN_DRIVE => 1,
        MC_BLUE_DRIVE => 2,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    min_d.write_unaligned(0);
    cur_d.write_unaligned(st.rgb_drive[idx]);
    max_d.write_unaligned(100);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorRedGreenOrBlueDrive(
    hmonitor: HANDLE,
    drive_type: u32,
    drive: u32,
) -> BOOL {
    if drive > 100 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match drive_type {
        MC_RED_DRIVE => st.rgb_drive[0] = drive,
        MC_GREEN_DRIVE => st.rgb_drive[1] = drive,
        MC_BLUE_DRIVE => st.rgb_drive[2] = drive,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetMonitorRedGreenOrBlueGain(
    hmonitor: HANDLE,
    gain_type: u32,
    min_g: *mut u32,
    cur_g: *mut u32,
    max_g: *mut u32,
) -> BOOL {
    if min_g.is_null() || cur_g.is_null() || max_g.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let idx = match gain_type {
        MC_RED_GAIN => 0,
        MC_GREEN_GAIN => 1,
        MC_BLUE_GAIN => 2,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    min_g.write_unaligned(0);
    cur_g.write_unaligned(st.rgb_gain[idx]);
    max_g.write_unaligned(100);
    TRUE
}

pub unsafe extern "win64" fn SetMonitorRedGreenOrBlueGain(
    hmonitor: HANDLE,
    gain_type: u32,
    gain: u32,
) -> BOOL {
    if gain > 100 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match gain_type {
        MC_RED_GAIN => st.rgb_gain[0] = gain,
        MC_GREEN_GAIN => st.rgb_gain[1] = gain,
        MC_BLUE_GAIN => st.rgb_gain[2] = gain,
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetMonitorTechnologyType(
    hmonitor: HANDLE,
    tech_type: *mut u32,
) -> BOOL {
    if tech_type.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(hmonitor as usize)) {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    tech_type.write_unaligned(MC_THIN_FILM_TRANSISTOR);
    TRUE
}

pub unsafe extern "win64" fn GetTimingReport(
    hmonitor: HANDLE,
    report: *mut MC_TIMING_REPORT,
) -> BOOL {
    if report.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let v_hz = st.refresh_hz;
    let h_hz = v_hz.saturating_mul(st.height_px).saturating_mul(105) / 100;
    report.write_unaligned(MC_TIMING_REPORT {
        dw_horizontal_frequency_in_hz: h_hz,
        dw_vertical_frequency_in_hz: v_hz,
        b_timing_status_byte: 0x03, // sync positive H + V
    });
    TRUE
}

pub unsafe extern "win64" fn GetVCPFeatureAndVCPFeatureReply(
    hmonitor: HANDLE,
    vcp_code: u8,
    pvct: *mut u32,
    current: *mut u32,
    maximum: *mut u32,
) -> BOOL {
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some((cur, max)) = st.get_vcp(vcp_code) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if !pvct.is_null() {
        pvct.write_unaligned(MC_SET_PARAMETER);
    }
    if !current.is_null() {
        current.write_unaligned(cur);
    }
    if !maximum.is_null() {
        maximum.write_unaligned(max);
    }
    TRUE
}

pub unsafe extern "win64" fn SetVCPFeature(
    hmonitor: HANDLE,
    vcp_code: u8,
    new_value: u32,
) -> BOOL {
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if st.set_vcp(vcp_code, new_value) {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_PARAMETER);
        FALSE
    }
}

pub unsafe extern "win64" fn GetCapabilitiesStringLength(
    hmonitor: HANDLE,
    length: *mut u32,
) -> BOOL {
    if length.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    // Includes null terminator per MSDN specification.
    length.write_unaligned((st.capabilities_string().len() + 1) as u32);
    TRUE
}

pub unsafe extern "win64" fn CapabilitiesRequestAndCapabilitiesReply(
    hmonitor: HANDLE,
    buffer: LPSTR,
    length: u32,
) -> BOOL {
    if buffer.is_null() || length == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let s = st.capabilities_string();
    let needed = s.len() + 1;
    if (length as usize) < needed {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), buffer, s.len());
    buffer.add(s.len()).write_unaligned(0);
    TRUE
}

pub unsafe extern "win64" fn RestoreMonitorFactoryDefaults(hmonitor: HANDLE) -> BOOL {
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    st.restore_all_defaults();
    TRUE
}

pub unsafe extern "win64" fn RestoreMonitorFactoryColorDefaults(hmonitor: HANDLE) -> BOOL {
    let mut map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    st.restore_color_defaults();
    TRUE
}

pub unsafe extern "win64" fn SaveCurrentMonitorSettings(hmonitor: HANDLE) -> BOOL {
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = map.get(&(hmonitor as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    saved_settings().lock().unwrap_or_else(|e| e.into_inner())
        .insert(state.display_id, state.clone());
    TRUE
}

pub unsafe extern "win64" fn SaveCurrentSettings(hmonitor: HANDLE) -> BOOL {
    SaveCurrentMonitorSettings(hmonitor)
}

pub unsafe extern "win64" fn DegaussMonitor(hmonitor: HANDLE) -> BOOL {
    let map = phys_monitors().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(hmonitor as usize)) {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    // Modern LCD/TFT displays have no CRT degauss coil; report unsupported cleanly.
    set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    struct DummyD3D9Device;
    unsafe extern "win64" fn dummy_qi(
        this: *mut ComObj<DummyD3D9Device>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[])
    }
    fn dummy_device_vtbl() -> *const usize {
        static V: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                dummy_qi as *const () as usize,
                com_add_ref::<DummyD3D9Device> as *const () as usize,
                com_release::<DummyD3D9Device> as *const () as usize,
            ]
        })
    }

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = *(obj as *const *const usize);
        let addr = *vtbl.add(slot);
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn dxva2_device_manager_and_video_services() {
        unsafe {
            let mut token = 0u32;
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(DXVA2CreateDirect3DDeviceManager9(&mut token, &mut mgr), S_OK);
            assert!(!mgr.is_null());

            let reset_dev: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) -> HRESULT = vtbl_fn(mgr, 3);
            let open_h: unsafe extern "win64" fn(*mut c_void, *mut HANDLE) -> HRESULT = vtbl_fn(mgr, 4);
            let close_h: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT = vtbl_fn(mgr, 5);
            let test_dev: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT = vtbl_fn(mgr, 6);
            let lock_dev: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut *mut c_void, BOOL) -> HRESULT = vtbl_fn(mgr, 7);
            let unlock_dev: unsafe extern "win64" fn(*mut c_void, HANDLE, BOOL) -> HRESULT = vtbl_fn(mgr, 8);
            let get_svc: unsafe extern "win64" fn(*mut c_void, HANDLE, *const Guid, *mut *mut c_void) -> HRESULT = vtbl_fn(mgr, 9);

            // Before ResetDevice -> DXVA2_E_NOT_INITIALIZED.
            let mut h1: HANDLE = std::ptr::null_mut();
            assert_eq!(open_h(mgr, &mut h1), DXVA2_E_NOT_INITIALIZED);

            let dev = ComObj::new(dummy_device_vtbl(), DummyD3D9Device) as *mut c_void;
            assert_eq!(reset_dev(mgr, dev, token.wrapping_add(1)), E_INVALIDARG);
            assert_eq!(reset_dev(mgr, dev, token), S_OK);

            // Open, test, lock, non-blocking re-lock fails, unlock.
            assert_eq!(open_h(mgr, &mut h1), S_OK);
            assert!(!h1.is_null());
            assert_eq!(test_dev(mgr, h1), S_OK);

            let mut locked_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(lock_dev(mgr, h1, &mut locked_dev, FALSE), S_OK);
            assert_eq!(locked_dev, dev);
            let mut second_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(lock_dev(mgr, h1, &mut second_dev, FALSE), DXVA2_E_VIDEO_DEVICE_LOCKED);
            assert_eq!(unlock_dev(mgr, h1, FALSE), S_OK);
            com_call_release(locked_dev);

            // GetVideoService -> IDirectXVideoProcessorService.
            let mut vp_svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_svc(mgr, h1, &IID_IDirectXVideoProcessorService, &mut vp_svc), S_OK);
            assert!(!vp_svc.is_null());

            let get_guids: unsafe extern "win64" fn(*mut c_void, *const DXVA2_VideoDesc, *mut u32, *mut *mut Guid) -> HRESULT =
                vtbl_fn(vp_svc, 5);
            let get_rts: unsafe extern "win64" fn(*mut c_void, *const Guid, *const DXVA2_VideoDesc, *mut u32, *mut *mut u32) -> HRESULT =
                vtbl_fn(vp_svc, 6);
            let get_caps: unsafe extern "win64" fn(*mut c_void, *const Guid, *const DXVA2_VideoDesc, u32, *mut DXVA2_VideoProcessorCaps) -> HRESULT =
                vtbl_fn(vp_svc, 8);
            let create_vp: unsafe extern "win64" fn(*mut c_void, *const Guid, *const DXVA2_VideoDesc, u32, u32, *mut *mut c_void) -> HRESULT =
                vtbl_fn(vp_svc, 11);

            let desc = DXVA2_VideoDesc {
                sample_width: 1920,
                sample_height: 1080,
                format: D3DFMT_NV12,
                ..Default::default()
            };
            let mut n_guids = 0u32;
            let mut p_guids: *mut Guid = std::ptr::null_mut();
            assert_eq!(get_guids(vp_svc, &desc, &mut n_guids, &mut p_guids), S_OK);
            assert_eq!(n_guids, 1);
            assert_eq!(*p_guids, DXVA2_VideoProcProgressiveDevice);
            CoTaskMemFree(p_guids as *mut c_void);

            let mut n_rts = 0u32;
            let mut p_rts: *mut u32 = std::ptr::null_mut();
            assert_eq!(get_rts(vp_svc, &DXVA2_VideoProcProgressiveDevice, &desc, &mut n_rts, &mut p_rts), S_OK);
            assert_eq!(n_rts, 2);
            CoTaskMemFree(p_rts as *mut c_void);

            let mut caps = DXVA2_VideoProcessorCaps::default();
            assert_eq!(get_caps(vp_svc, &DXVA2_VideoProcProgressiveDevice, &desc, D3DFMT_X8R8G8B8, &mut caps), S_OK);
            assert_eq!(caps.device_caps, DXVA2_VPDEV_HARDWARE);

            let mut vp: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_vp(vp_svc, &DXVA2_VideoProcProgressiveDevice, &desc, D3DFMT_X8R8G8B8, 2, &mut vp), S_OK);
            let vp_get_range: unsafe extern "win64" fn(*mut c_void, u32, *mut DXVA2_ValueRange) -> HRESULT =
                vtbl_fn(vp, 6);
            let mut range = DXVA2_ValueRange::default();
            assert_eq!(vp_get_range(vp, DXVA2_PROCAMP_BRIGHTNESS, &mut range), S_OK);
            assert_eq!(range.min_value.value, -100);
            assert_eq!(range.max_value.value, 100);
            com_call_release(vp);

            // COM IUnknown identity between vp_svc and vd_svc on the same DeviceManagerObj.
            let vp_qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                vtbl_fn(vp_svc, 0);
            let mut vd_from_vp: *mut c_void = std::ptr::null_mut();
            assert_eq!(vp_qi(vp_svc, &IID_IDirectXVideoDecoderService, &mut vd_from_vp), S_OK);
            assert!(!vd_from_vp.is_null());
            let vd_qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                vtbl_fn(vd_from_vp, 0);
            let mut unk_from_vp: *mut c_void = std::ptr::null_mut();
            let mut unk_from_vd: *mut c_void = std::ptr::null_mut();
            assert_eq!(vp_qi(vp_svc, &IID_IUnknown, &mut unk_from_vp), S_OK);
            assert_eq!(vd_qi(vd_from_vp, &IID_IUnknown, &mut unk_from_vd), S_OK);
            assert_eq!(unk_from_vp, unk_from_vd);
            com_call_release(unk_from_vp);
            com_call_release(unk_from_vd);
            com_call_release(vd_from_vp);

            // Null-this safety on secondary COM interfaces (must not wrap via pointer sub).
            assert_eq!(vp_svc_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(vp_svc_release(std::ptr::null_mut()), 0);
            assert_eq!(vd_svc_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(vd_svc_release(std::ptr::null_mut()), 0);

            // ResetDevice invalidates existing handle h1 -> DXVA2_E_NEW_VIDEO_DEVICE.
            assert_eq!(reset_dev(mgr, dev, token), S_OK);
            assert_eq!(test_dev(mgr, h1), DXVA2_E_NEW_VIDEO_DEVICE);
            assert_eq!(close_h(mgr, h1), S_OK);
            assert_eq!(test_dev(mgr, h1), E_HANDLE);

            com_call_release(vp_svc);

            // DXVA2CreateVideoService shortcut for IDirectXVideoDecoderService.
            let mut vd_svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(DXVA2CreateVideoService(dev, &IID_IDirectXVideoDecoderService, &mut vd_svc), S_OK);
            let get_dec_guids: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut *mut Guid) -> HRESULT =
                vtbl_fn(vd_svc, 4);
            let get_dec_cfgs: unsafe extern "win64" fn(
                *mut c_void, *const Guid, *const DXVA2_VideoDesc, *mut c_void, *mut u32, *mut *mut DXVA2_ConfigPictureDecode
            ) -> HRESULT = vtbl_fn(vd_svc, 6);
            let mut dec_cnt = 0u32;
            let mut dec_guids: *mut Guid = std::ptr::null_mut();
            assert_eq!(get_dec_guids(vd_svc, &mut dec_cnt, &mut dec_guids), S_OK);
            assert_eq!(dec_cnt, 3);
            let mut cfg_cnt = 0u32;
            let mut cfgs: *mut DXVA2_ConfigPictureDecode = std::ptr::null_mut();
            assert_eq!(get_dec_cfgs(vd_svc, dec_guids, &desc, std::ptr::null_mut(), &mut cfg_cnt, &mut cfgs), S_OK);
            assert_eq!(cfg_cnt, 1);
            assert_eq!((*cfgs).config_min_render_target_buff_count, 4u16);
            CoTaskMemFree(cfgs as *mut c_void);
            CoTaskMemFree(dec_guids as *mut c_void);
            com_call_release(vd_svc);

            com_call_release(mgr);
            com_call_release(dev);
        }
    }

    #[test]
    fn dxva2_physical_monitor_enumeration_and_ddc_ci() {
        unsafe {
            let hmon = u32mon::MonitorFromPoint(0, 1) as HANDLE;
            assert!(!hmon.is_null());

            let mut count = 0u32;
            assert_eq!(GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count), TRUE);
            assert_eq!(count, 1);
            assert_eq!(GetNumberOfPhysicalMonitorsFromHMONITOR(std::ptr::null_mut(), &mut count), FALSE);

            let mut pm = PHYSICAL_MONITOR {
                h_physical_monitor: std::ptr::null_mut(),
                sz_physical_monitor_description: [0; 128],
            };
            assert_eq!(GetPhysicalMonitorsFromHMONITOR(hmon, 1, &mut pm), TRUE);
            let hp = pm.h_physical_monitor;
            assert!(!hp.is_null());

            // Capabilities & brightness / contrast / color temperature / geometry.
            let mut caps = 0u32;
            let mut temps = 0u32;
            assert_eq!(GetMonitorCapabilities(hp, &mut caps, &mut temps), TRUE);
            assert_ne!(caps & MC_CAPS_BRIGHTNESS, 0);
            assert_ne!(temps & MC_SUPPORTED_COLOR_TEMPERATURE_6500K, 0);

            let (mut lo, mut cur, mut hi) = (0u32, 0u32, 0u32);
            assert_eq!(GetMonitorBrightness(hp, &mut lo, &mut cur, &mut hi), TRUE);
            assert_eq!((lo, cur, hi), (0, 75, 100));
            assert_eq!(SetMonitorBrightness(hp, 88), TRUE);
            assert_eq!(SetMonitorBrightness(hp, 150), FALSE);
            assert_eq!(GetMonitorBrightness(hp, &mut lo, &mut cur, &mut hi), TRUE);
            assert_eq!(cur, 88);

            // Synced with VCP 0x10 (brightness).
            let (mut vct, mut vcp_cur, mut vcp_max) = (0u32, 0u32, 0u32);
            assert_eq!(GetVCPFeatureAndVCPFeatureReply(hp, VCP_BRIGHTNESS, &mut vct, &mut vcp_cur, &mut vcp_max), TRUE);
            assert_eq!((vct, vcp_cur, vcp_max), (MC_SET_PARAMETER, 88, 100));
            assert_eq!(SetVCPFeature(hp, VCP_CONTRAST, 64), TRUE);
            assert_eq!(GetMonitorContrast(hp, &mut lo, &mut cur, &mut hi), TRUE);
            assert_eq!(cur, 64);

            // Color temp, display area size & position.
            assert_eq!(SetMonitorColorTemperature(hp, MC_COLOR_TEMPERATURE_9300K), TRUE);
            let mut ct = 0u32;
            assert_eq!(GetMonitorColorTemperature(hp, &mut ct), TRUE);
            assert_eq!(ct, MC_COLOR_TEMPERATURE_9300K);

            assert_eq!(SetMonitorDisplayAreaSize(hp, MC_WIDTH, 60), TRUE);
            assert_eq!(GetMonitorDisplayAreaSize(hp, MC_WIDTH, &mut lo, &mut cur, &mut hi), TRUE);
            assert_eq!(cur, 60);
            assert_eq!(SetMonitorDisplayAreaPosition(hp, MC_VERTICAL_POSITION, 42), TRUE);
            assert_eq!(GetMonitorDisplayAreaPosition(hp, MC_VERTICAL_POSITION, &mut lo, &mut cur, &mut hi), TRUE);
            assert_eq!(cur, 42);

            // Capabilities string & timing report.
            let mut cap_len = 0u32;
            assert_eq!(GetCapabilitiesStringLength(hp, &mut cap_len), TRUE);
            assert!(cap_len > 20);
            let mut cap_buf = vec![0u8; cap_len as usize];
            assert_eq!(CapabilitiesRequestAndCapabilitiesReply(hp, cap_buf.as_mut_ptr(), cap_len), TRUE);
            let cap_str = std::str::from_utf8(&cap_buf[..cap_buf.len() - 1]).unwrap();
            assert!(cap_str.contains("prot(monitor)"));
            assert!(cap_str.contains("vcp("));

            let mut timing = MC_TIMING_REPORT::default();
            assert_eq!(GetTimingReport(hp, &mut timing), TRUE);
            let vhz = timing.dw_vertical_frequency_in_hz;
            let hhz = timing.dw_horizontal_frequency_in_hz;
            assert!(vhz >= 1 && hhz >= vhz);

            // Restore defaults & destroy.
            assert_eq!(RestoreMonitorFactoryDefaults(hp), TRUE);
            assert_eq!(GetMonitorBrightness(hp, &mut lo, &mut cur, &mut hi), TRUE);
            assert_eq!(cur, 75);

            assert_eq!(DestroyPhysicalMonitors(1, &mut pm), TRUE);
            assert_eq!(DestroyPhysicalMonitor(hp), FALSE);
        }
    }
}
