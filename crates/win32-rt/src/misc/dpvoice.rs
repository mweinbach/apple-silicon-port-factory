// Ported from Wine 11.23 dlls/dpvoice/ and include/dvoice.h (LGPL-2.1-or-later)

//! `dpvoice.dll`: DirectPlay Voice runtime.
//!
//! Exports `DirectPlayVoiceCreate` (ordinal 1), `DllGetClassObject`,
//! `DllCanUnloadNow`, `DllRegisterServer`, and `DllUnregisterServer`.
//! Implements `IDirectPlayVoiceClient` (17 slots), `IDirectPlayVoiceServer`
//! (13 slots), `IDirectPlayVoiceTest` (4 slots), and `IClassFactory` for
//! `CLSID_DirectPlayVoiceClient`, `CLSID_DirectPlayVoiceServer`, and
//! `CLSID_DirectPlayVoiceTest`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, ComPtr, Guid, IID_IClassFactory,
};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, HWND, LONG,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "DirectPlayVoiceCreate")];

// ============================================================================
// Constants, GUIDs & Structures (dvoice.h)
// ============================================================================

pub const CLSID_DIRECTPLAY_VOICE_CLIENT: Guid = guid("b9f3eb85-b781-4ac1-8d90-93a05ee37d7d");
pub const CLSID_DIRECTPLAY_VOICE_SERVER: Guid = guid("d3f5b8e6-9b78-4a4c-94ea-ca2397b663d3");
pub const CLSID_DIRECTPLAY_VOICE_TEST: Guid = guid("0f0f094b-b01c-4091-a14d-dd0cd807711a");

pub const IID_IDIRECTPLAY_VOICE_CLIENT: Guid = guid("1dfdc8ea-bcf7-41d6-b295-ab64b3b23306");
pub const IID_IDIRECTPLAY_VOICE_SERVER: Guid = guid("faa1c173-0468-43b6-8a2a-ea8a4f2076c9");
pub const IID_IDIRECTPLAY_VOICE_TEST: Guid = guid("d26af734-208b-41da-8224-e0ce79810be1");

pub const DPVCTGUID_NONE: Guid = guid("8de12fd4-7cb3-48ce-a7e8-9c47a22e8ac5");
pub const DPVCTGUID_ADPCM: Guid = guid("699b52c1-a885-46a8-a308-97172419adc7");
pub const DPVCTGUID_SC03: Guid = guid("7d82a29b-2242-4f82-8f39-5d1153df3e41");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

const fn make_dv_hresult(code: u32) -> HRESULT {
    (0x8000_0000u32 | (0x15u32 << 16) | code) as HRESULT
}

pub const DV_OK: HRESULT = S_OK;
pub const DV_FULLDUPLEX: HRESULT = ((0x15u32 << 16) | 0x0005) as HRESULT;
pub const DVERR_BUFFERTOOSMALL: HRESULT = make_dv_hresult(0x001E);
pub const DVERR_INVALIDFLAGS: HRESULT = make_dv_hresult(0x0078);
pub const DVERR_INVALIDOBJECT: HRESULT = make_dv_hresult(0x0082);
pub const DVERR_INVALIDPARAM: HRESULT = E_INVALIDARG;
pub const DVERR_INVALIDPOINTER: HRESULT = E_POINTER;
pub const DVERR_NOTSUPPORTED: HRESULT = E_NOTIMPL;
pub const DVERR_NOVOICESESSION: HRESULT = make_dv_hresult(0x012E);
pub const DVERR_NOTINITIALIZED: HRESULT = make_dv_hresult(0x0169);
pub const DVERR_CONNECTED: HRESULT = make_dv_hresult(0x016A);
pub const DVERR_NOTCONNECTED: HRESULT = make_dv_hresult(0x016B);
pub const DVERR_HOSTING: HRESULT = make_dv_hresult(0x017A);
pub const DVERR_NOTHOSTING: HRESULT = make_dv_hresult(0x017B);
pub const DVERR_INITIALIZED: HRESULT = make_dv_hresult(0x0187);
pub const DVERR_NOTRANSPORT: HRESULT = make_dv_hresult(0x0188);
pub const DVERR_GENERIC: HRESULT = E_FAIL;

pub type DVID = DWORD;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DvCaps {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
}
const _: () = assert!(std::mem::size_of::<DvCaps>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DvClientConfig {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub l_record_volume: LONG,
    pub l_playback_volume: LONG,
    pub dw_threshold: DWORD,
    pub dw_buffer_quality: DWORD,
    pub dw_buffer_aggressiveness: DWORD,
    pub dw_notify_period: DWORD,
}
const _: () = assert!(std::mem::size_of::<DvClientConfig>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DvCompressionInfo {
    pub dw_size: DWORD,
    pub guid_type: Guid,
    pub lpsz_name: *mut u16,
    pub lpsz_description: *mut u16,
    pub dw_flags: DWORD,
    pub dw_max_bits_per_second: DWORD,
}
const _: () = assert!(std::mem::size_of::<DvCompressionInfo>() == 48);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DvSessionDesc {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub dw_session_type: DWORD,
    pub guid_ct: Guid,
    pub dw_buffer_quality: DWORD,
    pub dw_buffer_aggressiveness: DWORD,
}
const _: () = assert!(std::mem::size_of::<DvSessionDesc>() == 36);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DvSoundDeviceConfig {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub guid_playback_device: Guid,
    pub lpds_playback_device: *mut c_void,
    pub guid_capture_device: Guid,
    pub lpds_capture_device: *mut c_void,
    pub hwnd_app_window: HWND,
    pub lpds_main_buffer: *mut c_void,
    pub dw_main_buffer_flags: DWORD,
    pub dw_main_buffer_priority: DWORD,
}
const _: () = assert!(std::mem::size_of::<DvSoundDeviceConfig>() == 80);

impl Default for DvSoundDeviceConfig {
    fn default() -> Self {
        Self {
            dw_size: std::mem::size_of::<Self>() as DWORD,
            dw_flags: 0,
            guid_playback_device: Guid::ZERO,
            lpds_playback_device: std::ptr::null_mut(),
            guid_capture_device: Guid::ZERO,
            lpds_capture_device: std::ptr::null_mut(),
            hwnd_app_window: std::ptr::null_mut(),
            lpds_main_buffer: std::ptr::null_mut(),
            dw_main_buffer_flags: 0,
            dw_main_buffer_priority: 0,
        }
    }
}

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Shared GetCompressionTypes Helper
// ============================================================================

struct CodecEntry {
    guid: Guid,
    name: &'static str,
    desc: &'static str,
    max_bps: u32,
}

const VOICE_CODECS: &[CodecEntry] = &[
    CodecEntry {
        guid: DPVCTGUID_NONE,
        name: "MS-PCM 64 kbit/s",
        desc: "Uncompressed PCM 8 kHz 8-bit mono",
        max_bps: 64_000,
    },
    CodecEntry {
        guid: DPVCTGUID_ADPCM,
        name: "MS-ADPCM 32.8 kbit/s",
        desc: "Microsoft ADPCM 8 kHz 4-bit mono",
        max_bps: 32_800,
    },
];

unsafe fn get_compression_types_impl(
    p_data: *mut u8,
    pdw_data_size: *mut DWORD,
    pdw_num_elements: *mut DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if pdw_data_size.is_null() || pdw_num_elements.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }

    let struct_sz = std::mem::size_of::<DvCompressionInfo>();
    let mut name_vecs: Vec<Vec<u16>> = Vec::with_capacity(VOICE_CODECS.len());
    let mut desc_vecs: Vec<Vec<u16>> = Vec::with_capacity(VOICE_CODECS.len());
    let mut total_bytes = struct_sz * VOICE_CODECS.len();
    for c in VOICE_CODECS {
        let nv: Vec<u16> = c.name.encode_utf16().chain(std::iter::once(0)).collect();
        let dv: Vec<u16> = c.desc.encode_utf16().chain(std::iter::once(0)).collect();
        total_bytes += (nv.len() + dv.len()) * 2;
        name_vecs.push(nv);
        desc_vecs.push(dv);
    }

    let caller_size = std::ptr::read_unaligned(pdw_data_size) as usize;
    std::ptr::write_unaligned(pdw_num_elements, VOICE_CODECS.len() as DWORD);
    std::ptr::write_unaligned(pdw_data_size, total_bytes as DWORD);

    if caller_size < total_bytes {
        return DVERR_BUFFERTOOSMALL;
    }
    if p_data.is_null() {
        return DVERR_INVALIDPOINTER;
    }

    let mut str_off = struct_sz * VOICE_CODECS.len();
    for (i, c) in VOICE_CODECS.iter().enumerate() {
        let name_ptr = p_data.add(str_off) as *mut u16;
        let nbytes = name_vecs[i].len() * 2;
        std::ptr::copy_nonoverlapping(name_vecs[i].as_ptr() as *const u8, p_data.add(str_off), nbytes);
        str_off += nbytes;

        let desc_ptr = p_data.add(str_off) as *mut u16;
        let dbytes = desc_vecs[i].len() * 2;
        std::ptr::copy_nonoverlapping(desc_vecs[i].as_ptr() as *const u8, p_data.add(str_off), dbytes);
        str_off += dbytes;

        let info = DvCompressionInfo {
            dw_size: struct_sz as DWORD,
            guid_type: c.guid,
            lpsz_name: name_ptr,
            lpsz_description: desc_ptr,
            dw_flags: 0,
            dw_max_bits_per_second: c.max_bps,
        };
        std::ptr::write_unaligned((p_data as *mut DvCompressionInfo).add(i), info);
    }

    DV_OK
}

// ============================================================================
// IDirectPlayVoiceClient (17 slots)
// ============================================================================

#[derive(Default)]
struct VoiceClientState {
    initialized: bool,
    connected: bool,
    transport: Option<ComPtr>,
    msg_handler: usize,
    user_ctx: usize,
    notify_mask: Vec<DWORD>,
    client_cfg: DvClientConfig,
    sound_cfg: DvSoundDeviceConfig,
    session_desc: DvSessionDesc,
    targets: Vec<DVID>,
}

struct VoiceClientInner {
    state: Mutex<VoiceClientState>,
}

impl Drop for VoiceClientInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PVoiceClient = *mut ComObj<VoiceClientInner>;

unsafe extern "win64" fn dpvc_qi(
    this: PVoiceClient,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDIRECTPLAY_VOICE_CLIENT])
}

unsafe extern "win64" fn dpvc_initialize(
    this: PVoiceClient,
    transport: *mut c_void,
    msg_handler: usize,
    user_ctx: *mut c_void,
    msg_mask: *const DWORD,
    mask_elems: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if transport.is_null() {
        return DVERR_NOTRANSPORT;
    }
    if msg_handler == 0 {
        return DVERR_INVALIDPARAM;
    }
    if mask_elems > 0 && msg_mask.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let Some(retained) = ComPtr::retain(transport) else {
        return DVERR_NOTRANSPORT;
    };
    let mut mask = Vec::with_capacity(mask_elems.min(64) as usize);
    for i in 0..mask_elems.min(64) as usize {
        mask.push(std::ptr::read_unaligned(msg_mask.add(i)));
    }
    let mut incoming = Some(retained);
    let hr = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.initialized {
            DVERR_INITIALIZED
        } else {
            st.initialized = true;
            st.transport = incoming.take();
            st.msg_handler = msg_handler;
            st.user_ctx = user_ctx as usize;
            st.notify_mask = mask;
            st.client_cfg.dw_size = std::mem::size_of::<DvClientConfig>() as DWORD;
            st.sound_cfg.dw_size = std::mem::size_of::<DvSoundDeviceConfig>() as DWORD;
            st.session_desc.dw_size = std::mem::size_of::<DvSessionDesc>() as DWORD;
            st.session_desc.guid_ct = DPVCTGUID_SC03;
            DV_OK
        }
    };
    drop(incoming);
    hr
}

unsafe extern "win64" fn dpvc_connect(
    this: PVoiceClient,
    sound_cfg: *const DvSoundDeviceConfig,
    client_cfg: *const DvClientConfig,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if sound_cfg.is_null() || client_cfg.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let sc = std::ptr::read_unaligned(sound_cfg);
    let cc = std::ptr::read_unaligned(client_cfg);
    if sc.dw_size != std::mem::size_of::<DvSoundDeviceConfig>() as DWORD
        || cc.dw_size != std::mem::size_of::<DvClientConfig>() as DWORD
    {
        return DVERR_INVALIDPARAM;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if st.connected {
        return DVERR_CONNECTED;
    }
    st.sound_cfg = sc;
    st.client_cfg = cc;
    st.connected = true;
    DV_OK
}

unsafe extern "win64" fn dpvc_disconnect(this: PVoiceClient, _dw_flags: DWORD) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if !st.connected {
        return DVERR_NOTCONNECTED;
    }
    st.connected = false;
    DV_OK
}

unsafe extern "win64" fn dpvc_get_session_desc(
    this: PVoiceClient,
    out: *mut DvSessionDesc,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if out.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if !st.connected {
        return DVERR_NOTCONNECTED;
    }
    std::ptr::write_unaligned(out, st.session_desc);
    DV_OK
}

unsafe extern "win64" fn dpvc_get_client_config(
    this: PVoiceClient,
    out: *mut DvClientConfig,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if out.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    std::ptr::write_unaligned(out, st.client_cfg);
    DV_OK
}

unsafe extern "win64" fn dpvc_set_client_config(
    this: PVoiceClient,
    cfg: *const DvClientConfig,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if cfg.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let cc = std::ptr::read_unaligned(cfg);
    if cc.dw_size != std::mem::size_of::<DvClientConfig>() as DWORD {
        return DVERR_INVALIDPARAM;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    st.client_cfg = cc;
    DV_OK
}

unsafe extern "win64" fn dpvc_get_caps(this: PVoiceClient, out: *mut DvCaps) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if out.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let cur = std::ptr::read_unaligned(out);
    if cur.dw_size != std::mem::size_of::<DvCaps>() as DWORD {
        return DVERR_INVALIDPARAM;
    }
    std::ptr::write_unaligned(out, DvCaps { dw_size: std::mem::size_of::<DvCaps>() as DWORD, dw_flags: 0 });
    DV_OK
}

unsafe extern "win64" fn dpvc_get_compression_types(
    this: PVoiceClient,
    p_data: *mut u8,
    pdw_data_size: *mut DWORD,
    pdw_num_elements: *mut DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    get_compression_types_impl(p_data, pdw_data_size, pdw_num_elements, dw_flags)
}

unsafe extern "win64" fn dpvc_set_transmit_targets(
    this: PVoiceClient,
    targets: *const DVID,
    num_targets: DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }
    if num_targets > 0 && targets.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    st.targets.clear();
    for i in 0..num_targets.min(1024) as usize {
        st.targets.push(std::ptr::read_unaligned(targets.add(i)));
    }
    DV_OK
}

unsafe extern "win64" fn dpvc_get_transmit_targets(
    this: PVoiceClient,
    targets: *mut DVID,
    pdw_num_targets: *mut DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if pdw_num_targets.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    let cap = std::ptr::read_unaligned(pdw_num_targets) as usize;
    let count = st.targets.len();
    std::ptr::write_unaligned(pdw_num_targets, count as DWORD);
    if cap < count {
        return DVERR_BUFFERTOOSMALL;
    }
    if count > 0 {
        if targets.is_null() {
            return DVERR_INVALIDPOINTER;
        }
        for (i, &id) in st.targets.iter().enumerate() {
            std::ptr::write_unaligned(targets.add(i), id);
        }
    }
    DV_OK
}

unsafe extern "win64" fn dpvc_create_3d_sound_buffer(
    this: PVoiceClient,
    _dvid: DVID,
    _src_buf: *mut c_void,
    _priority: DWORD,
    _flags: DWORD,
    out_buf: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    write_null_out(out_buf);
    DVERR_NOTSUPPORTED
}

unsafe extern "win64" fn dpvc_delete_3d_sound_buffer(
    this: PVoiceClient,
    _dvid: DVID,
    _user_buf: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    DVERR_NOTSUPPORTED
}

unsafe extern "win64" fn dpvc_set_notify_mask(
    this: PVoiceClient,
    mask: *const DWORD,
    elems: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if elems > 0 && mask.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    st.notify_mask.clear();
    for i in 0..elems.min(64) as usize {
        st.notify_mask.push(std::ptr::read_unaligned(mask.add(i)));
    }
    DV_OK
}

unsafe extern "win64" fn dpvc_get_sound_device_config(
    this: PVoiceClient,
    out: *mut DvSoundDeviceConfig,
    pdw_size: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if pdw_size.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    let needed = std::mem::size_of::<DvSoundDeviceConfig>() as DWORD;
    let cap = std::ptr::read_unaligned(pdw_size);
    std::ptr::write_unaligned(pdw_size, needed);
    if cap < needed {
        return DVERR_BUFFERTOOSMALL;
    }
    if out.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    std::ptr::write_unaligned(out, st.sound_cfg);
    DV_OK
}

fn voice_client_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dpvc_qi as *const () as usize,
            com_add_ref::<VoiceClientInner> as *const () as usize,
            com_release::<VoiceClientInner> as *const () as usize,
            dpvc_initialize as *const () as usize,
            dpvc_connect as *const () as usize,
            dpvc_disconnect as *const () as usize,
            dpvc_get_session_desc as *const () as usize,
            dpvc_get_client_config as *const () as usize,
            dpvc_set_client_config as *const () as usize,
            dpvc_get_caps as *const () as usize,
            dpvc_get_compression_types as *const () as usize,
            dpvc_set_transmit_targets as *const () as usize,
            dpvc_get_transmit_targets as *const () as usize,
            dpvc_create_3d_sound_buffer as *const () as usize,
            dpvc_delete_3d_sound_buffer as *const () as usize,
            dpvc_set_notify_mask as *const () as usize,
            dpvc_get_sound_device_config as *const () as usize,
        ]
    })
}

// ============================================================================
// IDirectPlayVoiceServer (13 slots)
// ============================================================================

#[derive(Default)]
struct VoiceServerState {
    initialized: bool,
    hosting: bool,
    transport: Option<ComPtr>,
    msg_handler: usize,
    user_ctx: usize,
    notify_mask: Vec<DWORD>,
    session_desc: DvSessionDesc,
    targets: HashMap<DVID, Vec<DVID>>,
}

struct VoiceServerInner {
    state: Mutex<VoiceServerState>,
}

impl Drop for VoiceServerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PVoiceServer = *mut ComObj<VoiceServerInner>;

unsafe extern "win64" fn dpvs_qi(
    this: PVoiceServer,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDIRECTPLAY_VOICE_SERVER])
}

unsafe extern "win64" fn dpvs_initialize(
    this: PVoiceServer,
    transport: *mut c_void,
    msg_handler: usize,
    user_ctx: *mut c_void,
    msg_mask: *const DWORD,
    mask_elems: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if transport.is_null() {
        return DVERR_NOTRANSPORT;
    }
    if msg_handler == 0 {
        return DVERR_INVALIDPARAM;
    }
    if mask_elems > 0 && msg_mask.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let Some(retained) = ComPtr::retain(transport) else {
        return DVERR_NOTRANSPORT;
    };
    let mut mask = Vec::with_capacity(mask_elems.min(64) as usize);
    for i in 0..mask_elems.min(64) as usize {
        mask.push(std::ptr::read_unaligned(msg_mask.add(i)));
    }
    let mut incoming = Some(retained);
    let hr = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.initialized {
            DVERR_INITIALIZED
        } else {
            st.initialized = true;
            st.transport = incoming.take();
            st.msg_handler = msg_handler;
            st.user_ctx = user_ctx as usize;
            st.notify_mask = mask;
            st.session_desc.dw_size = std::mem::size_of::<DvSessionDesc>() as DWORD;
            st.session_desc.guid_ct = DPVCTGUID_SC03;
            DV_OK
        }
    };
    drop(incoming);
    hr
}

unsafe extern "win64" fn dpvs_start_session(
    this: PVoiceServer,
    desc: *const DvSessionDesc,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if desc.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }
    let d = std::ptr::read_unaligned(desc);
    if d.dw_size != std::mem::size_of::<DvSessionDesc>() as DWORD {
        return DVERR_INVALIDPARAM;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if st.hosting {
        return DVERR_HOSTING;
    }
    st.session_desc = d;
    st.hosting = true;
    DV_OK
}

unsafe extern "win64" fn dpvs_stop_session(this: PVoiceServer, dw_flags: DWORD) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if !st.hosting {
        return DVERR_NOTHOSTING;
    }
    st.hosting = false;
    st.targets.clear();
    DV_OK
}

unsafe extern "win64" fn dpvs_get_session_desc(
    this: PVoiceServer,
    out: *mut DvSessionDesc,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if out.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if !st.hosting {
        return DVERR_NOVOICESESSION;
    }
    std::ptr::write_unaligned(out, st.session_desc);
    DV_OK
}

unsafe extern "win64" fn dpvs_set_session_desc(
    this: PVoiceServer,
    desc: *const DvSessionDesc,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if desc.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let d = std::ptr::read_unaligned(desc);
    if d.dw_size != std::mem::size_of::<DvSessionDesc>() as DWORD {
        return DVERR_INVALIDPARAM;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    if !st.hosting {
        return DVERR_NOTHOSTING;
    }
    st.session_desc = d;
    DV_OK
}

unsafe extern "win64" fn dpvs_get_caps(this: PVoiceServer, out: *mut DvCaps) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if out.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let cur = std::ptr::read_unaligned(out);
    if cur.dw_size != std::mem::size_of::<DvCaps>() as DWORD {
        return DVERR_INVALIDPARAM;
    }
    std::ptr::write_unaligned(out, DvCaps { dw_size: std::mem::size_of::<DvCaps>() as DWORD, dw_flags: 0 });
    DV_OK
}

unsafe extern "win64" fn dpvs_get_compression_types(
    this: PVoiceServer,
    p_data: *mut u8,
    pdw_data_size: *mut DWORD,
    pdw_num_elements: *mut DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    get_compression_types_impl(p_data, pdw_data_size, pdw_num_elements, dw_flags)
}

unsafe extern "win64" fn dpvs_set_transmit_targets(
    this: PVoiceServer,
    source: DVID,
    targets: *const DVID,
    num_targets: DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }
    if num_targets > 0 && targets.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    let mut list = Vec::with_capacity(num_targets.min(1024) as usize);
    for i in 0..num_targets.min(1024) as usize {
        list.push(std::ptr::read_unaligned(targets.add(i)));
    }
    st.targets.insert(source, list);
    DV_OK
}

unsafe extern "win64" fn dpvs_get_transmit_targets(
    this: PVoiceServer,
    source: DVID,
    targets: *mut DVID,
    pdw_num_targets: *mut DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if pdw_num_targets.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    if dw_flags != 0 {
        return DVERR_INVALIDFLAGS;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    let list = st.targets.get(&source).map(Vec::as_slice).unwrap_or(&[]);
    let cap = std::ptr::read_unaligned(pdw_num_targets) as usize;
    std::ptr::write_unaligned(pdw_num_targets, list.len() as DWORD);
    if cap < list.len() {
        return DVERR_BUFFERTOOSMALL;
    }
    if !list.is_empty() {
        if targets.is_null() {
            return DVERR_INVALIDPOINTER;
        }
        for (i, &id) in list.iter().enumerate() {
            std::ptr::write_unaligned(targets.add(i), id);
        }
    }
    DV_OK
}

unsafe extern "win64" fn dpvs_set_notify_mask(
    this: PVoiceServer,
    mask: *const DWORD,
    elems: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    if elems > 0 && mask.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DVERR_NOTINITIALIZED;
    }
    st.notify_mask.clear();
    for i in 0..elems.min(64) as usize {
        st.notify_mask.push(std::ptr::read_unaligned(mask.add(i)));
    }
    DV_OK
}

fn voice_server_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dpvs_qi as *const () as usize,
            com_add_ref::<VoiceServerInner> as *const () as usize,
            com_release::<VoiceServerInner> as *const () as usize,
            dpvs_initialize as *const () as usize,
            dpvs_start_session as *const () as usize,
            dpvs_stop_session as *const () as usize,
            dpvs_get_session_desc as *const () as usize,
            dpvs_set_session_desc as *const () as usize,
            dpvs_get_caps as *const () as usize,
            dpvs_get_compression_types as *const () as usize,
            dpvs_set_transmit_targets as *const () as usize,
            dpvs_get_transmit_targets as *const () as usize,
            dpvs_set_notify_mask as *const () as usize,
        ]
    })
}

// ============================================================================
// IDirectPlayVoiceTest (4 slots)
// ============================================================================

struct VoiceTestInner;
impl Drop for VoiceTestInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PVoiceTest = *mut ComObj<VoiceTestInner>;

unsafe extern "win64" fn dpvt_qi(
    this: PVoiceTest,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDIRECTPLAY_VOICE_TEST])
}

unsafe extern "win64" fn dpvt_check_audio_setup(
    this: PVoiceTest,
    _guid_playback: *const Guid,
    _guid_capture: *const Guid,
    _hwnd_parent: HWND,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DVERR_INVALIDOBJECT;
    }
    DV_FULLDUPLEX
}

fn voice_test_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dpvt_qi as *const () as usize,
            com_add_ref::<VoiceTestInner> as *const () as usize,
            com_release::<VoiceTestInner> as *const () as usize,
            dpvt_check_audio_setup as *const () as usize,
        ]
    })
}

// ============================================================================
// Object Creation & IClassFactory
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum VoiceClass {
    Client,
    Server,
    Test,
}

unsafe fn create_voice_object(
    kind: VoiceClass,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    match kind {
        VoiceClass::Client => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                voice_client_vtbl(),
                VoiceClientInner { state: Mutex::new(VoiceClientState::default()) },
            );
            let hr = dpvc_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        VoiceClass::Server => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(
                voice_server_vtbl(),
                VoiceServerInner { state: Mutex::new(VoiceServerState::default()) },
            );
            let hr = dpvs_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        VoiceClass::Test => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(voice_test_vtbl(), VoiceTestInner);
            let hr = dpvt_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}

struct VoiceFactoryInner {
    kind: VoiceClass,
}
type PVoiceCF = *mut ComObj<VoiceFactoryInner>;

unsafe extern "win64" fn vcf_qi(
    this: PVoiceCF,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn vcf_create_instance(
    this: PVoiceCF,
    punk_outer: *mut c_void,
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
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_voice_object(ComObj::inner(this).kind, riid, ppv)
}

unsafe extern "win64" fn vcf_lock_server(_this: PVoiceCF, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn voice_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            vcf_qi as *const () as usize,
            com_add_ref::<VoiceFactoryInner> as *const () as usize,
            com_release::<VoiceFactoryInner> as *const () as usize,
            vcf_create_instance as *const () as usize,
            vcf_lock_server as *const () as usize,
        ]
    })
}

// ============================================================================
// DLL Exports (dpvoice.dll)
// ============================================================================

pub unsafe extern "win64" fn DirectPlayVoiceCreate(
    p_iid: *const Guid,
    ppv_interface: *mut *mut c_void,
) -> HRESULT {
    if ppv_interface.is_null() {
        return DVERR_INVALIDPOINTER;
    }
    write_null_out(ppv_interface);
    let Some(id) = read_guid(p_iid) else {
        return DVERR_INVALIDPOINTER;
    };
    if id == IID_IDIRECTPLAY_VOICE_CLIENT || id == CLSID_DIRECTPLAY_VOICE_CLIENT {
        create_voice_object(VoiceClass::Client, &IID_IDIRECTPLAY_VOICE_CLIENT, ppv_interface)
    } else if id == IID_IDIRECTPLAY_VOICE_SERVER || id == CLSID_DIRECTPLAY_VOICE_SERVER {
        create_voice_object(VoiceClass::Server, &IID_IDIRECTPLAY_VOICE_SERVER, ppv_interface)
    } else if id == IID_IDIRECTPLAY_VOICE_TEST || id == CLSID_DIRECTPLAY_VOICE_TEST {
        create_voice_object(VoiceClass::Test, &IID_IDIRECTPLAY_VOICE_TEST, ppv_interface)
    } else {
        E_NOINTERFACE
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
    let kind = if clsid == CLSID_DIRECTPLAY_VOICE_CLIENT {
        VoiceClass::Client
    } else if clsid == CLSID_DIRECTPLAY_VOICE_SERVER {
        VoiceClass::Server
    } else if clsid == CLSID_DIRECTPLAY_VOICE_TEST {
        VoiceClass::Test
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(voice_cf_vtbl(), VoiceFactoryInner { kind });
    let hr = vcf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 && ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    use crate::com::{com_call_release, com_call_slot};

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vt = std::ptr::read_unaligned(obj as *const *const usize);
        let addr = std::ptr::read_unaligned(vt.add(slot));
        std::mem::transmute_copy(&addr)
    }

    unsafe extern "win64" fn dummy_handler(_ctx: *mut c_void, _msg_id: DWORD, _msg: *mut c_void) -> HRESULT {
        S_OK
    }

    #[test]
    fn dpvoice_client_server_test_and_codecs() {
        unsafe {
            let mut client: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectPlayVoiceCreate(&IID_IDIRECTPLAY_VOICE_CLIENT, &mut client), DV_OK);
            assert!(!client.is_null());

            // Query compression types (first probe size, then fetch).
            let get_ct: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                *mut DWORD,
                *mut DWORD,
                DWORD,
            ) -> HRESULT = vtbl_fn(client, 10);
            let mut size = 0u32;
            let mut count = 0u32;
            assert_eq!(get_ct(client, std::ptr::null_mut(), &mut size, &mut count, 0), DVERR_BUFFERTOOSMALL);
            assert_eq!(count, 2);
            assert!(size >= 96);

            let mut buf = vec![0u8; size as usize];
            assert_eq!(get_ct(client, buf.as_mut_ptr(), &mut size, &mut count, 0), DV_OK);
            let first = std::ptr::read_unaligned(buf.as_ptr() as *const DvCompressionInfo);
            assert_eq!(first.guid_type, DPVCTGUID_NONE);
            assert_eq!(first.dw_max_bits_per_second, 64_000);
            let name = crate::strings::read_wide_z(first.lpsz_name, 128);
            assert_eq!(name, "MS-PCM 64 kbit/s");

            // Initialize client using voice test object as a valid COM transport.
            let mut test_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectPlayVoiceCreate(&IID_IDIRECTPLAY_VOICE_TEST, &mut test_obj), DV_OK);
            let check_audio: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid, HWND, DWORD) -> HRESULT =
                vtbl_fn(test_obj, 3);
            assert_eq!(
                check_audio(test_obj, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), 0),
                DV_FULLDUPLEX
            );

            let c_init: unsafe extern "win64" fn(*mut c_void, *mut c_void, usize, *mut c_void, *const DWORD, DWORD) -> HRESULT =
                vtbl_fn(client, 3);
            assert_eq!(c_init(client, std::ptr::null_mut(), dummy_handler as *const () as usize, std::ptr::null_mut(), std::ptr::null(), 0), DVERR_NOTRANSPORT);
            assert_eq!(c_init(client, test_obj, dummy_handler as *const () as usize, std::ptr::null_mut(), std::ptr::null(), 0), DV_OK);

            // Set & get transmit targets.
            let set_t: unsafe extern "win64" fn(*mut c_void, *const DVID, DWORD, DWORD) -> HRESULT =
                vtbl_fn(client, 11);
            let get_t: unsafe extern "win64" fn(*mut c_void, *mut DVID, *mut DWORD, DWORD) -> HRESULT =
                vtbl_fn(client, 12);
            let targets_in = [10u32, 20u32];
            assert_eq!(set_t(client, targets_in.as_ptr(), 2, 0), DV_OK);
            let mut targets_out = [0u32; 2];
            let mut t_cnt = 2u32;
            assert_eq!(get_t(client, targets_out.as_mut_ptr(), &mut t_cnt, 0), DV_OK);
            assert_eq!(t_cnt, 2);
            assert_eq!(targets_out, targets_in);

            // Server via DllGetClassObject.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DIRECTPLAY_VOICE_SERVER, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut srv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDIRECTPLAY_VOICE_SERVER as *const Guid) as u64,
                    (&mut srv as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let s_init: unsafe extern "win64" fn(*mut c_void, *mut c_void, usize, *mut c_void, *const DWORD, DWORD) -> HRESULT =
                vtbl_fn(srv, 3);
            let s_start: unsafe extern "win64" fn(*mut c_void, *const DvSessionDesc, DWORD) -> HRESULT =
                vtbl_fn(srv, 4);
            let s_stop: unsafe extern "win64" fn(*mut c_void, DWORD) -> HRESULT = vtbl_fn(srv, 5);
            assert_eq!(s_init(srv, test_obj, dummy_handler as *const () as usize, std::ptr::null_mut(), std::ptr::null(), 0), DV_OK);
            let desc = DvSessionDesc {
                dw_size: std::mem::size_of::<DvSessionDesc>() as DWORD,
                dw_flags: 0,
                dw_session_type: 1,
                guid_ct: DPVCTGUID_NONE,
                dw_buffer_quality: 0,
                dw_buffer_aggressiveness: 0,
            };
            assert_eq!(s_start(srv, &desc, 0), DV_OK);
            assert_eq!(s_stop(srv, 0), DV_OK);

            com_call_release(srv);
            com_call_release(cf);
            com_call_release(client);
            com_call_release(test_obj);
        }
    }
}
