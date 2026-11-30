// Ported from Wine 11.23 dlls/dsdmo/ and include/dsound.h (LGPL-2.1-or-later)

//! `dsdmo.dll`: DirectSound DMO audio effects COM server.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`.
//! Serves all 9 standard DirectSoundFX DMO CLSIDs:
//! - `CLSID_DirectSoundFXChorus` (`GUID_DSFX_STANDARD_CHORUS`)
//! - `CLSID_DirectSoundFXCompressor` (`GUID_DSFX_STANDARD_COMPRESSOR`)
//! - `CLSID_DirectSoundFXDistortion` (`GUID_DSFX_STANDARD_DISTORTION`)
//! - `CLSID_DirectSoundFXEcho` (`GUID_DSFX_STANDARD_ECHO`)
//! - `CLSID_DirectSoundFXFlanger` (`GUID_DSFX_STANDARD_FLANGER`)
//! - `CLSID_DirectSoundFXGargle` (`GUID_DSFX_STANDARD_GARGLE`)
//! - `CLSID_DirectSoundFXParamEq` (`GUID_DSFX_STANDARD_PARAMEQ`)
//! - `CLSID_DirectSoundFXWavesReverb` (`GUID_DSFX_WAVES_REVERB`)
//! - `CLSID_DirectSoundFXI3DL2Reverb` (`GUID_DSFX_STANDARD_I3DL2REVERB`)
//!
//! Every effect object exposes `IUnknown` (with aggregation), `IMediaObject`,
//! `IMediaObjectInPlace` (with real in-place PCM 8/16 & IEEE float32 DSP),
//! `IMediaParams` (`SetParam` via `win64_bridge!`), `IMediaParamInfo`, and its
//! typed `IDirectSoundFX*` parameter interface (including all 30 I3DL2 environment presets).

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable, register_vtable_once, write_null_out, ComObj,
    Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::msdmo::{
    DMOCATEGORY_AUDIO_EFFECT, DMORegister, DMOUnregister, DmoMediaType, DmoOutputDataBuffer,
    DmoPartialMediaType, DMO_E_INVALIDSTREAMINDEX, DMO_E_NOTACCEPTING, DMO_E_NO_MORE_ITEMS,
    DMO_E_TYPE_NOT_ACCEPTED, DMO_E_TYPE_NOT_SET, DMO_INPLACE_ZERO,
    DMO_INPUT_STATUSF_ACCEPT_DATA, DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT,
    DMO_OUTPUT_STREAMF_WHOLE_SAMPLES, DMO_SET_TYPEF_CLEAR, DMO_SET_TYPEF_TEST_ONLY,
    FORMAT_WAVEFORMATEX, IID_IMediaObject, IID_IMediaObjectInPlace, MEDIASUBTYPE_IEEE_FLOAT,
    MEDIASUBTYPE_PCM, MEDIATYPE_AUDIO,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs, IIDs & ABI Parameter Structs (dsound.h / medparam.idl)
// ============================================================================

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;

pub const GUID_DSFX_STANDARD_GARGLE: Guid = guid("dafd8210-5711-4b91-9fe3-f75b7ae279bf");
pub const GUID_DSFX_STANDARD_CHORUS: Guid = guid("efe6629c-81f7-4281-bd91-c9d604a95af6");
pub const GUID_DSFX_STANDARD_FLANGER: Guid = guid("efca3d92-dfd8-4672-a603-7420894bad98");
pub const GUID_DSFX_STANDARD_ECHO: Guid = guid("ef3e932c-d40b-4f51-8ccf-3f98f1b29d5d");
pub const GUID_DSFX_STANDARD_DISTORTION: Guid = guid("ef114c90-cd1d-484e-96e5-09cfaf912a21");
pub const GUID_DSFX_STANDARD_COMPRESSOR: Guid = guid("ef011f79-4000-406d-87af-bffb3fc39d57");
pub const GUID_DSFX_STANDARD_PARAMEQ: Guid = guid("120ced89-3bf4-4173-a132-3cb406cf3231");
pub const GUID_DSFX_STANDARD_I3DL2REVERB: Guid = guid("ef985e71-d5c7-42d4-ba4d-2d073e2e96f4");
pub const GUID_DSFX_WAVES_REVERB: Guid = guid("87fc0268-9a55-4360-95aa-004a1d9de26c");

pub const IID_IMediaParamInfo: Guid = guid("6d6cbb60-a223-44aa-842f-a2f06750be6d");
pub const IID_IMediaParams: Guid = guid("6d6cbb61-a223-44aa-842f-a2f06750be6e");
pub const GUID_TIME_REFERENCE: Guid = guid("93ad712b-daa0-4ffe-bc81-b02300974552");

pub const IID_IDirectSoundFXGargle: Guid = guid("d616f352-d622-11ce-aac5-0020af0b99a3");
pub const IID_IDirectSoundFXChorus: Guid = guid("880842e3-145f-43e6-a934-a71806e50547");
pub const IID_IDirectSoundFXFlanger: Guid = guid("903e9878-2c92-4072-9b2c-ea68f5396783");
pub const IID_IDirectSoundFXEcho: Guid = guid("8bd28edf-50db-4e92-a2bd-445488d1ed42");
pub const IID_IDirectSoundFXDistortion: Guid = guid("8ecf4326-455f-4d8b-bda9-8d5d3e9e3e0b");
pub const IID_IDirectSoundFXCompressor: Guid = guid("4bbd1154-62f6-4e2c-a15c-d3b6c417f7a0");
pub const IID_IDirectSoundFXParamEq: Guid = guid("c03ca9fe-fe90-4204-8078-82334cd177da");
pub const IID_IDirectSoundFXWavesReverb: Guid = guid("46858c3a-0dc6-45e3-b760-d4eef16cb325");
pub const IID_IDirectSoundFXI3DL2Reverb: Guid = guid("4b166a6a-0d66-43f3-80e3-ee6280dee1a4");

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxGargle {
    pub rate_hz: u32,
    pub wave_shape: u32,
}
impl Default for DsfxGargle {
    fn default() -> Self {
        Self { rate_hz: 20, wave_shape: 0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxChorus {
    pub wet_dry_mix: f32,
    pub depth: f32,
    pub feedback: f32,
    pub frequency: f32,
    pub waveform: i32,
    pub delay: f32,
    pub phase: i32,
}
impl Default for DsfxChorus {
    fn default() -> Self {
        Self {
            wet_dry_mix: 50.0,
            depth: 10.0,
            feedback: 25.0,
            frequency: 1.1,
            waveform: 1,
            delay: 16.0,
            phase: 3,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxFlanger {
    pub wet_dry_mix: f32,
    pub depth: f32,
    pub feedback: f32,
    pub frequency: f32,
    pub waveform: i32,
    pub delay: f32,
    pub phase: i32,
}
impl Default for DsfxFlanger {
    fn default() -> Self {
        Self {
            wet_dry_mix: 50.0,
            depth: 100.0,
            feedback: -50.0,
            frequency: 0.25,
            waveform: 1,
            delay: 2.0,
            phase: 2,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxEcho {
    pub wet_dry_mix: f32,
    pub feedback: f32,
    pub left_delay: f32,
    pub right_delay: f32,
    pub pan_delay: i32,
}
impl Default for DsfxEcho {
    fn default() -> Self {
        Self {
            wet_dry_mix: 50.0,
            feedback: 50.0,
            left_delay: 500.0,
            right_delay: 500.0,
            pan_delay: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxDistortion {
    pub gain: f32,
    pub edge: f32,
    pub post_eq_center_frequency: f32,
    pub post_eq_bandwidth: f32,
    pub pre_lowpass_cutoff: f32,
}
impl Default for DsfxDistortion {
    fn default() -> Self {
        Self {
            gain: -18.0,
            edge: 15.0,
            post_eq_center_frequency: 2400.0,
            post_eq_bandwidth: 2400.0,
            pre_lowpass_cutoff: 8000.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxCompressor {
    pub gain: f32,
    pub attack: f32,
    pub release: f32,
    pub threshold: f32,
    pub ratio: f32,
    pub predelay: f32,
}
impl Default for DsfxCompressor {
    fn default() -> Self {
        Self {
            gain: 0.0,
            attack: 10.0,
            release: 200.0,
            threshold: -20.0,
            ratio: 3.0,
            predelay: 4.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxParamEq {
    pub center: f32,
    pub bandwidth: f32,
    pub gain: f32,
}
impl Default for DsfxParamEq {
    fn default() -> Self {
        Self { center: 8000.0, bandwidth: 12.0, gain: 0.0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxWavesReverb {
    pub in_gain: f32,
    pub reverb_mix: f32,
    pub reverb_time: f32,
    pub high_freq_rt_ratio: f32,
}
impl Default for DsfxWavesReverb {
    fn default() -> Self {
        Self {
            in_gain: 0.0,
            reverb_mix: 0.0,
            reverb_time: 1000.0,
            high_freq_rt_ratio: 0.001,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DsfxI3dl2Reverb {
    pub room: i32,
    pub room_hf: i32,
    pub room_rolloff_factor: f32,
    pub decay_time: f32,
    pub decay_hf_ratio: f32,
    pub reflections: i32,
    pub reflections_delay: f32,
    pub reverb: i32,
    pub reverb_delay: f32,
    pub diffusion: f32,
    pub density: f32,
    pub hf_reference: f32,
}

impl Default for DsfxI3dl2Reverb {
    fn default() -> Self {
        I3DL2_PRESETS[0]
    }
}

const I3DL2_PRESETS: [DsfxI3dl2Reverb; 30] = [
    // 0: DEFAULT
    DsfxI3dl2Reverb { room: -1000, room_hf: -100, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.83, reflections: -2602, reflections_delay: 0.007, reverb: 200, reverb_delay: 0.011, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 1: GENERIC
    DsfxI3dl2Reverb { room: -1000, room_hf: -100, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.83, reflections: -2602, reflections_delay: 0.007, reverb: 200, reverb_delay: 0.011, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 2: PADDEDCELL
    DsfxI3dl2Reverb { room: -1000, room_hf: -6000, room_rolloff_factor: 0.0, decay_time: 0.17, decay_hf_ratio: 0.10, reflections: -1204, reflections_delay: 0.001, reverb: 207, reverb_delay: 0.002, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 3: ROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -454, room_rolloff_factor: 0.0, decay_time: 0.40, decay_hf_ratio: 0.83, reflections: -1646, reflections_delay: 0.002, reverb: 53, reverb_delay: 0.003, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 4: BATHROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -1200, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.54, reflections: -370, reflections_delay: 0.007, reverb: 1030, reverb_delay: 0.011, diffusion: 100.0, density: 60.0, hf_reference: 5000.0 },
    // 5: LIVINGROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -6000, room_rolloff_factor: 0.0, decay_time: 0.50, decay_hf_ratio: 0.10, reflections: -1376, reflections_delay: 0.003, reverb: -1104, reverb_delay: 0.004, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 6: STONEROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -300, room_rolloff_factor: 0.0, decay_time: 2.31, decay_hf_ratio: 0.64, reflections: -711, reflections_delay: 0.012, reverb: 83, reverb_delay: 0.017, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 7: AUDITORIUM
    DsfxI3dl2Reverb { room: -1000, room_hf: -476, room_rolloff_factor: 0.0, decay_time: 4.32, decay_hf_ratio: 0.59, reflections: -789, reflections_delay: 0.020, reverb: -289, reverb_delay: 0.030, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 8: CONCERTHALL
    DsfxI3dl2Reverb { room: -1000, room_hf: -500, room_rolloff_factor: 0.0, decay_time: 3.92, decay_hf_ratio: 0.70, reflections: -1230, reflections_delay: 0.020, reverb: -2, reverb_delay: 0.029, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 9: CAVE
    DsfxI3dl2Reverb { room: -1000, room_hf: 0, room_rolloff_factor: 0.0, decay_time: 2.91, decay_hf_ratio: 1.30, reflections: -602, reflections_delay: 0.015, reverb: -302, reverb_delay: 0.022, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 10: ARENA
    DsfxI3dl2Reverb { room: -1000, room_hf: -698, room_rolloff_factor: 0.0, decay_time: 7.24, decay_hf_ratio: 0.33, reflections: -1166, reflections_delay: 0.020, reverb: 16, reverb_delay: 0.030, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 11: HANGAR
    DsfxI3dl2Reverb { room: -1000, room_hf: -1000, room_rolloff_factor: 0.0, decay_time: 10.05, decay_hf_ratio: 0.23, reflections: -602, reflections_delay: 0.020, reverb: 198, reverb_delay: 0.030, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 12: CARPETEDHALLWAY
    DsfxI3dl2Reverb { room: -1000, room_hf: -4000, room_rolloff_factor: 0.0, decay_time: 0.30, decay_hf_ratio: 0.10, reflections: -1831, reflections_delay: 0.002, reverb: -1630, reverb_delay: 0.030, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 13: HALLWAY
    DsfxI3dl2Reverb { room: -1000, room_hf: -300, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.59, reflections: -1219, reflections_delay: 0.007, reverb: 441, reverb_delay: 0.011, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 14: STONECORRIDOR
    DsfxI3dl2Reverb { room: -1000, room_hf: -237, room_rolloff_factor: 0.0, decay_time: 2.70, decay_hf_ratio: 0.79, reflections: -1214, reflections_delay: 0.013, reverb: 395, reverb_delay: 0.020, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 15: ALLEY
    DsfxI3dl2Reverb { room: -1000, room_hf: -270, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.86, reflections: -1204, reflections_delay: 0.007, reverb: -4, reverb_delay: 0.011, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 16: FOREST
    DsfxI3dl2Reverb { room: -1000, room_hf: -3300, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.54, reflections: -2560, reflections_delay: 0.162, reverb: -613, reverb_delay: 0.088, diffusion: 79.0, density: 100.0, hf_reference: 5000.0 },
    // 17: CITY
    DsfxI3dl2Reverb { room: -1000, room_hf: -800, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.67, reflections: -2273, reflections_delay: 0.007, reverb: 2217, reverb_delay: 0.011, diffusion: 50.0, density: 100.0, hf_reference: 5000.0 },
    // 18: MOUNTAINS
    DsfxI3dl2Reverb { room: -1000, room_hf: -2500, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.21, reflections: -2780, reflections_delay: 0.300, reverb: -2014, reverb_delay: 0.100, diffusion: 27.0, density: 100.0, hf_reference: 5000.0 },
    // 19: QUARRY
    DsfxI3dl2Reverb { room: -1000, room_hf: -1000, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.83, reflections: -10000, reflections_delay: 0.061, reverb: 500, reverb_delay: 0.025, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 20: PLAIN
    DsfxI3dl2Reverb { room: -1000, room_hf: -2000, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.50, reflections: -2466, reflections_delay: 0.179, reverb: -2514, reverb_delay: 0.100, diffusion: 21.0, density: 100.0, hf_reference: 5000.0 },
    // 21: PARKINGLOT
    DsfxI3dl2Reverb { room: -1000, room_hf: 0, room_rolloff_factor: 0.0, decay_time: 1.65, decay_hf_ratio: 1.50, reflections: -1363, reflections_delay: 0.008, reverb: -1153, reverb_delay: 0.012, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 22: SEWERPIPE
    DsfxI3dl2Reverb { room: -1000, room_hf: -1000, room_rolloff_factor: 0.0, decay_time: 2.81, decay_hf_ratio: 0.14, reflections: 429, reflections_delay: 0.014, reverb: 648, reverb_delay: 0.011, diffusion: 80.0, density: 60.0, hf_reference: 5000.0 },
    // 23: UNDERWATER
    DsfxI3dl2Reverb { room: -1000, room_hf: -4000, room_rolloff_factor: 0.0, decay_time: 1.49, decay_hf_ratio: 0.10, reflections: -449, reflections_delay: 0.007, reverb: 1700, reverb_delay: 0.011, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 24: SMALLROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -600, room_rolloff_factor: 0.0, decay_time: 1.10, decay_hf_ratio: 0.83, reflections: -400, reflections_delay: 0.005, reverb: 500, reverb_delay: 0.010, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 25: MEDIUMROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -600, room_rolloff_factor: 0.0, decay_time: 1.30, decay_hf_ratio: 0.83, reflections: -1000, reflections_delay: 0.010, reverb: -200, reverb_delay: 0.020, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 26: LARGEROOM
    DsfxI3dl2Reverb { room: -1000, room_hf: -600, room_rolloff_factor: 0.0, decay_time: 1.50, decay_hf_ratio: 0.83, reflections: -1600, reflections_delay: 0.020, reverb: -1000, reverb_delay: 0.040, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 27: MEDIUMHALL
    DsfxI3dl2Reverb { room: -1000, room_hf: -600, room_rolloff_factor: 0.0, decay_time: 1.80, decay_hf_ratio: 0.70, reflections: -1300, reflections_delay: 0.015, reverb: -800, reverb_delay: 0.030, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 28: LARGEHALL
    DsfxI3dl2Reverb { room: -1000, room_hf: -600, room_rolloff_factor: 0.0, decay_time: 1.80, decay_hf_ratio: 0.70, reflections: -2000, reflections_delay: 0.030, reverb: -1400, reverb_delay: 0.060, diffusion: 100.0, density: 100.0, hf_reference: 5000.0 },
    // 29: PLATE
    DsfxI3dl2Reverb { room: -1000, room_hf: -200, room_rolloff_factor: 0.0, decay_time: 1.30, decay_hf_ratio: 0.90, reflections: 0, reflections_delay: 0.002, reverb: 0, reverb_delay: 0.010, diffusion: 100.0, density: 75.0, hf_reference: 5000.0 },
];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MpParamInfo {
    pub mp_type: u32,
    pub mop_caps: u32,
    pub min_value: f32,
    pub max_value: f32,
    pub neutral_value: f32,
    pub unit_text: [u16; 32],
    pub label: [u16; 32],
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct WaveFmt {
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    cb_size: u16,
}

const _: () = assert!(std::mem::size_of::<DsfxGargle>() == 8);
const _: () = assert!(std::mem::size_of::<DsfxChorus>() == 28);
const _: () = assert!(std::mem::size_of::<DsfxFlanger>() == 28);
const _: () = assert!(std::mem::size_of::<DsfxEcho>() == 20);
const _: () = assert!(std::mem::size_of::<DsfxDistortion>() == 20);
const _: () = assert!(std::mem::size_of::<DsfxCompressor>() == 24);
const _: () = assert!(std::mem::size_of::<DsfxParamEq>() == 12);
const _: () = assert!(std::mem::size_of::<DsfxWavesReverb>() == 16);
const _: () = assert!(std::mem::size_of::<DsfxI3dl2Reverb>() == 48);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Effect DSP State & In-Place Audio Processors
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum EffectKind {
    Chorus,
    Compressor,
    Distortion,
    Echo,
    Flanger,
    Gargle,
    ParamEq,
    WavesReverb,
    I3dl2Reverb,
}

impl EffectKind {
    fn iface_iid(self) -> Guid {
        match self {
            EffectKind::Chorus => IID_IDirectSoundFXChorus,
            EffectKind::Compressor => IID_IDirectSoundFXCompressor,
            EffectKind::Distortion => IID_IDirectSoundFXDistortion,
            EffectKind::Echo => IID_IDirectSoundFXEcho,
            EffectKind::Flanger => IID_IDirectSoundFXFlanger,
            EffectKind::Gargle => IID_IDirectSoundFXGargle,
            EffectKind::ParamEq => IID_IDirectSoundFXParamEq,
            EffectKind::WavesReverb => IID_IDirectSoundFXWavesReverb,
            EffectKind::I3dl2Reverb => IID_IDirectSoundFXI3DL2Reverb,
        }
    }
}

#[derive(Clone)]
enum EffectParams {
    Chorus(DsfxChorus),
    Compressor(DsfxCompressor),
    Distortion(DsfxDistortion),
    Echo(DsfxEcho),
    Flanger(DsfxFlanger),
    Gargle(DsfxGargle),
    ParamEq(DsfxParamEq),
    WavesReverb(DsfxWavesReverb),
    I3dl2Reverb { params: DsfxI3dl2Reverb, preset: u32, quality: i32 },
}

impl EffectParams {
    fn default_for(kind: EffectKind) -> Self {
        match kind {
            EffectKind::Chorus => EffectParams::Chorus(DsfxChorus::default()),
            EffectKind::Compressor => EffectParams::Compressor(DsfxCompressor::default()),
            EffectKind::Distortion => EffectParams::Distortion(DsfxDistortion::default()),
            EffectKind::Echo => EffectParams::Echo(DsfxEcho::default()),
            EffectKind::Flanger => EffectParams::Flanger(DsfxFlanger::default()),
            EffectKind::Gargle => EffectParams::Gargle(DsfxGargle::default()),
            EffectKind::ParamEq => EffectParams::ParamEq(DsfxParamEq::default()),
            EffectKind::WavesReverb => EffectParams::WavesReverb(DsfxWavesReverb::default()),
            EffectKind::I3dl2Reverb => EffectParams::I3dl2Reverb {
                params: DsfxI3dl2Reverb::default(),
                preset: 0,
                quality: 2,
            },
        }
    }

    fn param_count(&self) -> u32 {
        match self {
            EffectParams::Gargle(_) => 2,
            EffectParams::ParamEq(_) => 3,
            EffectParams::WavesReverb(_) => 4,
            EffectParams::Echo(_) | EffectParams::Distortion(_) => 5,
            EffectParams::Compressor(_) => 6,
            EffectParams::Chorus(_) | EffectParams::Flanger(_) => 7,
            EffectParams::I3dl2Reverb { .. } => 12,
        }
    }

    fn get_param_f32(&self, idx: u32) -> Option<f32> {
        match self {
            EffectParams::Gargle(p) => match idx {
                0 => Some(p.rate_hz as f32),
                1 => Some(p.wave_shape as f32),
                _ => None,
            },
            EffectParams::ParamEq(p) => match idx {
                0 => Some(p.center),
                1 => Some(p.bandwidth),
                2 => Some(p.gain),
                _ => None,
            },
            EffectParams::Echo(p) => match idx {
                0 => Some(p.wet_dry_mix),
                1 => Some(p.feedback),
                2 => Some(p.left_delay),
                3 => Some(p.right_delay),
                4 => Some(p.pan_delay as f32),
                _ => None,
            },
            EffectParams::Distortion(p) => match idx {
                0 => Some(p.gain),
                1 => Some(p.edge),
                2 => Some(p.post_eq_center_frequency),
                3 => Some(p.post_eq_bandwidth),
                4 => Some(p.pre_lowpass_cutoff),
                _ => None,
            },
            EffectParams::Compressor(p) => match idx {
                0 => Some(p.gain),
                1 => Some(p.attack),
                2 => Some(p.release),
                3 => Some(p.threshold),
                4 => Some(p.ratio),
                5 => Some(p.predelay),
                _ => None,
            },
            EffectParams::Chorus(p) => match idx {
                0 => Some(p.wet_dry_mix),
                1 => Some(p.depth),
                2 => Some(p.feedback),
                3 => Some(p.frequency),
                4 => Some(p.waveform as f32),
                5 => Some(p.delay),
                6 => Some(p.phase as f32),
                _ => None,
            },
            EffectParams::Flanger(p) => match idx {
                0 => Some(p.wet_dry_mix),
                1 => Some(p.depth),
                2 => Some(p.feedback),
                3 => Some(p.frequency),
                4 => Some(p.waveform as f32),
                5 => Some(p.delay),
                6 => Some(p.phase as f32),
                _ => None,
            },
            EffectParams::WavesReverb(p) => match idx {
                0 => Some(p.in_gain),
                1 => Some(p.reverb_mix),
                2 => Some(p.reverb_time),
                3 => Some(p.high_freq_rt_ratio),
                _ => None,
            },
            EffectParams::I3dl2Reverb { params: p, .. } => match idx {
                0 => Some(p.room as f32),
                1 => Some(p.room_hf as f32),
                2 => Some(p.room_rolloff_factor),
                3 => Some(p.decay_time),
                4 => Some(p.decay_hf_ratio),
                5 => Some(p.reflections as f32),
                6 => Some(p.reflections_delay),
                7 => Some(p.reverb as f32),
                8 => Some(p.reverb_delay),
                9 => Some(p.diffusion),
                10 => Some(p.density),
                11 => Some(p.hf_reference),
                _ => None,
            },
        }
    }

    fn set_param_f32(&mut self, idx: u32, v: f32) -> bool {
        if !v.is_finite() {
            return false;
        }
        match self {
            EffectParams::Gargle(p) => match idx {
                0 => p.rate_hz = (v.round() as u32).clamp(1, 1000),
                1 => p.wave_shape = (v.round() as u32).min(1),
                _ => return false,
            },
            EffectParams::ParamEq(p) => match idx {
                0 => p.center = v.clamp(80.0, 16000.0),
                1 => p.bandwidth = v.clamp(1.0, 36.0),
                2 => p.gain = v.clamp(-15.0, 15.0),
                _ => return false,
            },
            EffectParams::Echo(p) => match idx {
                0 => p.wet_dry_mix = v.clamp(0.0, 100.0),
                1 => p.feedback = v.clamp(0.0, 100.0),
                2 => p.left_delay = v.clamp(1.0, 2000.0),
                3 => p.right_delay = v.clamp(1.0, 2000.0),
                4 => p.pan_delay = (v.round() as i32).clamp(0, 1),
                _ => return false,
            },
            EffectParams::Distortion(p) => match idx {
                0 => p.gain = v.clamp(-60.0, 0.0),
                1 => p.edge = v.clamp(0.0, 100.0),
                2 => p.post_eq_center_frequency = v.clamp(100.0, 8000.0),
                3 => p.post_eq_bandwidth = v.clamp(100.0, 8000.0),
                4 => p.pre_lowpass_cutoff = v.clamp(100.0, 8000.0),
                _ => return false,
            },
            EffectParams::Compressor(p) => match idx {
                0 => p.gain = v.clamp(-60.0, 60.0),
                1 => p.attack = v.clamp(0.01, 500.0),
                2 => p.release = v.clamp(50.0, 3000.0),
                3 => p.threshold = v.clamp(-60.0, 0.0),
                4 => p.ratio = v.clamp(1.0, 100.0),
                5 => p.predelay = v.clamp(0.0, 4.0),
                _ => return false,
            },
            EffectParams::Chorus(p) => match idx {
                0 => p.wet_dry_mix = v.clamp(0.0, 100.0),
                1 => p.depth = v.clamp(0.0, 100.0),
                2 => p.feedback = v.clamp(-99.0, 99.0),
                3 => p.frequency = v.clamp(0.0, 10.0),
                4 => p.waveform = (v.round() as i32).clamp(0, 1),
                5 => p.delay = v.clamp(0.0, 20.0),
                6 => p.phase = (v.round() as i32).clamp(0, 4),
                _ => return false,
            },
            EffectParams::Flanger(p) => match idx {
                0 => p.wet_dry_mix = v.clamp(0.0, 100.0),
                1 => p.depth = v.clamp(0.0, 100.0),
                2 => p.feedback = v.clamp(-99.0, 99.0),
                3 => p.frequency = v.clamp(0.0, 10.0),
                4 => p.waveform = (v.round() as i32).clamp(0, 1),
                5 => p.delay = v.clamp(0.0, 4.0),
                6 => p.phase = (v.round() as i32).clamp(0, 4),
                _ => return false,
            },
            EffectParams::WavesReverb(p) => match idx {
                0 => p.in_gain = v.clamp(-96.0, 0.0),
                1 => p.reverb_mix = v.clamp(-96.0, 0.0),
                2 => p.reverb_time = v.clamp(0.001, 3000.0),
                3 => p.high_freq_rt_ratio = v.clamp(0.001, 0.999),
                _ => return false,
            },
            EffectParams::I3dl2Reverb { params: p, .. } => match idx {
                0 => p.room = (v.round() as i32).clamp(-10000, 0),
                1 => p.room_hf = (v.round() as i32).clamp(-10000, 0),
                2 => p.room_rolloff_factor = v.clamp(0.0, 10.0),
                3 => p.decay_time = v.clamp(0.1, 20.0),
                4 => p.decay_hf_ratio = v.clamp(0.1, 2.0),
                5 => p.reflections = (v.round() as i32).clamp(-10000, 1000),
                6 => p.reflections_delay = v.clamp(0.0, 0.3),
                7 => p.reverb = (v.round() as i32).clamp(-10000, 2000),
                8 => p.reverb_delay = v.clamp(0.0, 0.1),
                9 => p.diffusion = v.clamp(0.0, 100.0),
                10 => p.density = v.clamp(0.0, 100.0),
                11 => p.hf_reference = v.clamp(20.0, 20000.0),
                _ => return false,
            },
        }
        true
    }
}

#[derive(Clone)]
struct EffectState {
    kind: EffectKind,
    format: Option<WaveFmt>,
    output_set: bool,
    params: EffectParams,
    time_format: Guid,
    time_data: u32,
    // DSP state
    phase: f64,
    env: f32,
    biquad_z1: [f32; 2],
    biquad_z2: [f32; 2],
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    delay_idx: usize,
    pending_buf: Vec<u8>,
}

impl EffectState {
    fn new(kind: EffectKind) -> Self {
        Self {
            kind,
            format: None,
            output_set: false,
            params: EffectParams::default_for(kind),
            time_format: GUID_TIME_REFERENCE,
            time_data: 10_000_000,
            phase: 0.0,
            env: 0.0,
            biquad_z1: [0.0; 2],
            biquad_z2: [0.0; 2],
            delay_l: vec![0.0; 96_000],
            delay_r: vec![0.0; 96_000],
            delay_idx: 0,
            pending_buf: Vec::new(),
        }
    }

    fn flush(&mut self) {
        self.phase = 0.0;
        self.env = 0.0;
        self.biquad_z1 = [0.0; 2];
        self.biquad_z2 = [0.0; 2];
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.delay_idx = 0;
        self.pending_buf.clear();
    }

    fn process_f32(&mut self, samples: &mut [f32], ch: usize, sr: f32) {
        let frames = samples.len() / ch;
        let dlen = self.delay_l.len();
        match self.params.clone() {
            EffectParams::Gargle(p) => {
                let inc = (p.rate_hz.max(1) as f64) / (sr as f64);
                for f in 0..frames {
                    let ph = self.phase.fract() as f32;
                    let gain = if p.wave_shape == 1 {
                        if ph < 0.5 { 1.0 } else { 0.0 }
                    } else if ph < 0.5 {
                        ph * 2.0
                    } else {
                        (1.0 - ph) * 2.0
                    };
                    self.phase += inc;
                    for c in 0..ch {
                        samples[f * ch + c] *= gain;
                    }
                }
            }
            EffectParams::ParamEq(p) => {
                let a = 10.0f32.powf(p.gain / 40.0);
                let w0 = std::f32::consts::TAU * (p.center / sr).clamp(0.001, 0.45);
                let cos_w0 = w0.cos();
                let sin_w0 = w0.sin();
                let bw_oct = (p.bandwidth / 12.0).max(0.05);
                let alpha = sin_w0 * ((std::f32::consts::LN_2 * 0.5 * bw_oct * w0 / sin_w0).sinh());
                let b0 = 1.0 + alpha * a;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0 - alpha * a;
                let a0 = 1.0 + alpha / a;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha / a;
                let (b0, b1, b2, a1, a2) = (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);
                for f in 0..frames {
                    for c in 0..ch.min(2) {
                        let x = samples[f * ch + c];
                        let y = b0 * x + self.biquad_z1[c];
                        self.biquad_z1[c] = b1 * x - a1 * y + self.biquad_z2[c];
                        self.biquad_z2[c] = b2 * x - a2 * y;
                        samples[f * ch + c] = y;
                    }
                }
            }
            EffectParams::Distortion(p) => {
                let gain = 10.0f32.powf(p.gain / 20.0);
                let drive = 1.0 + p.edge * 0.25;
                for s in samples.iter_mut() {
                    *s = (*s * drive).tanh() * gain;
                }
            }
            EffectParams::Compressor(p) => {
                let thresh = 10.0f32.powf(p.threshold / 20.0);
                let makeup = 10.0f32.powf(p.gain / 20.0);
                let atk = (-1.0 / (p.attack.max(0.01) * 0.001 * sr)).exp();
                let rel = (-1.0 / (p.release.max(1.0) * 0.001 * sr)).exp();
                let inv_ratio = 1.0 / p.ratio.max(1.0);
                for f in 0..frames {
                    let mut peak = 0.0f32;
                    for c in 0..ch {
                        peak = peak.max(samples[f * ch + c].abs());
                    }
                    let coeff = if peak > self.env { atk } else { rel };
                    self.env = coeff * self.env + (1.0 - coeff) * peak;
                    let gain = if self.env > thresh && self.env > 1e-6 {
                        (thresh / self.env).powf(1.0 - inv_ratio) * makeup
                    } else {
                        makeup
                    };
                    for c in 0..ch {
                        samples[f * ch + c] *= gain;
                    }
                }
            }
            EffectParams::Echo(p) => {
                let wet = (p.wet_dry_mix * 0.01).clamp(0.0, 1.0);
                let dry = 1.0 - wet;
                let fb = (p.feedback * 0.01).clamp(0.0, 0.98);
                let dl = ((p.left_delay * 0.001 * sr) as usize).clamp(1, dlen - 1);
                let dr = ((p.right_delay * 0.001 * sr) as usize).clamp(1, dlen - 1);
                for f in 0..frames {
                    let xl = samples[f * ch];
                    let xr = if ch > 1 { samples[f * ch + 1] } else { xl };
                    let rl = self.delay_l[(self.delay_idx + dlen - dl) % dlen];
                    let rr = self.delay_r[(self.delay_idx + dlen - dr) % dlen];
                    if p.pan_delay != 0 {
                        self.delay_l[self.delay_idx] = (xl + rr * fb).clamp(-8.0, 8.0);
                        self.delay_r[self.delay_idx] = (xr + rl * fb).clamp(-8.0, 8.0);
                    } else {
                        self.delay_l[self.delay_idx] = (xl + rl * fb).clamp(-8.0, 8.0);
                        self.delay_r[self.delay_idx] = (xr + rr * fb).clamp(-8.0, 8.0);
                    }
                    self.delay_idx = (self.delay_idx + 1) % dlen;
                    samples[f * ch] = dry * xl + wet * rl;
                    if ch > 1 {
                        samples[f * ch + 1] = dry * xr + wet * rr;
                    }
                }
            }
            EffectParams::Chorus(p) => {
                self.process_mod_delay(samples, ch, sr, p.wet_dry_mix, p.depth, p.feedback, p.frequency, p.waveform, p.delay);
            }
            EffectParams::Flanger(p) => {
                self.process_mod_delay(samples, ch, sr, p.wet_dry_mix, p.depth, p.feedback, p.frequency, p.waveform, p.delay);
            }
            EffectParams::WavesReverb(p) => {
                let in_g = 10.0f32.powf(p.in_gain / 20.0);
                let wet = 10.0f32.powf(p.reverb_mix / 20.0).clamp(0.0, 1.0);
                let fb = (0.3 + 0.55 * (p.reverb_time / 3000.0)).clamp(0.1, 0.9);
                self.process_reverb(samples, ch, sr, in_g, wet, fb);
            }
            EffectParams::I3dl2Reverb { params: p, .. } => {
                let wet = 10.0f32.powf((p.room as f32) / 2000.0).clamp(0.0, 1.0);
                let fb = (0.35 + 0.5 * (p.decay_time / 20.0)).clamp(0.1, 0.92);
                self.process_reverb(samples, ch, sr, 1.0, wet, fb);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_mod_delay(
        &mut self,
        samples: &mut [f32],
        ch: usize,
        sr: f32,
        wet_pct: f32,
        depth_pct: f32,
        fb_pct: f32,
        freq: f32,
        waveform: i32,
        delay_ms: f32,
    ) {
        let frames = samples.len() / ch;
        let dlen = self.delay_l.len();
        let wet = (wet_pct * 0.01).clamp(0.0, 1.0);
        let dry = 1.0 - wet;
        let fb = (fb_pct * 0.01).clamp(-0.95, 0.95);
        let base_samp = (delay_ms * 0.001 * sr).max(1.0);
        let depth_samp = base_samp * (depth_pct * 0.005);
        let inc = (freq as f64) / (sr as f64);
        for f in 0..frames {
            let ph = self.phase.fract() as f32;
            let lfo = if waveform == 1 {
                (ph * std::f32::consts::TAU).sin()
            } else if ph < 0.5 {
                ph * 4.0 - 1.0
            } else {
                3.0 - ph * 4.0
            };
            self.phase += inc;
            let tap = ((base_samp + depth_samp * lfo).round() as usize).clamp(1, dlen - 1);
            let xl = samples[f * ch];
            let xr = if ch > 1 { samples[f * ch + 1] } else { xl };
            let rl = self.delay_l[(self.delay_idx + dlen - tap) % dlen];
            let rr = self.delay_r[(self.delay_idx + dlen - tap) % dlen];
            self.delay_l[self.delay_idx] = (xl + rl * fb).clamp(-8.0, 8.0);
            self.delay_r[self.delay_idx] = (xr + rr * fb).clamp(-8.0, 8.0);
            self.delay_idx = (self.delay_idx + 1) % dlen;
            samples[f * ch] = dry * xl + wet * rl;
            if ch > 1 {
                samples[f * ch + 1] = dry * xr + wet * rr;
            }
        }
    }

    fn process_reverb(&mut self, samples: &mut [f32], ch: usize, sr: f32, in_g: f32, wet: f32, fb: f32) {
        let frames = samples.len() / ch;
        let dlen = self.delay_l.len();
        let tap_l = ((0.0297 * sr) as usize).clamp(1, dlen - 1);
        let tap_r = ((0.0371 * sr) as usize).clamp(1, dlen - 1);
        for f in 0..frames {
            let xl = samples[f * ch] * in_g;
            let xr = (if ch > 1 { samples[f * ch + 1] } else { samples[f * ch] }) * in_g;
            let rl = self.delay_l[(self.delay_idx + dlen - tap_l) % dlen];
            let rr = self.delay_r[(self.delay_idx + dlen - tap_r) % dlen];
            self.delay_l[self.delay_idx] = (xl + rl * fb).clamp(-8.0, 8.0);
            self.delay_r[self.delay_idx] = (xr + rr * fb).clamp(-8.0, 8.0);
            self.delay_idx = (self.delay_idx + 1) % dlen;
            samples[f * ch] = xl + wet * rl;
            if ch > 1 {
                samples[f * ch + 1] = xr + wet * rr;
            }
        }
    }

    fn process_bytes_in_place(&mut self, data: &mut [u8], zero_input: bool) {
        let Some(fmt) = self.format else {
            return;
        };
        let ch = fmt.channels as usize;
        let sr = fmt.samples_per_sec.max(1) as f32;
        if ch == 0 {
            return;
        }
        match (fmt.format_tag, fmt.bits_per_sample) {
            (WAVE_FORMAT_IEEE_FLOAT, 32) => {
                let n = data.len() / 4;
                let mut buf = vec![0.0f32; n];
                if !zero_input {
                    for i in 0..n {
                        buf[i] = f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
                    }
                }
                self.process_f32(&mut buf, ch, sr);
                for i in 0..n {
                    data[i * 4..i * 4 + 4].copy_from_slice(&buf[i].to_le_bytes());
                }
            }
            (WAVE_FORMAT_PCM, 16) => {
                let n = data.len() / 2;
                let mut buf = vec![0.0f32; n];
                if !zero_input {
                    for i in 0..n {
                        buf[i] = i16::from_le_bytes([data[i * 2], data[i * 2 + 1]]) as f32 / 32768.0;
                    }
                }
                self.process_f32(&mut buf, ch, sr);
                for i in 0..n {
                    let s = (buf[i].clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    data[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
                }
            }
            (WAVE_FORMAT_PCM, 8) => {
                let n = data.len();
                let mut buf = vec![0.0f32; n];
                if !zero_input {
                    for i in 0..n {
                        buf[i] = (data[i] as f32 - 128.0) / 128.0;
                    }
                }
                self.process_f32(&mut buf, ch, sr);
                for i in 0..n {
                    data[i] = ((buf[i].clamp(-1.0, 1.0) * 127.0) + 128.0).round() as u8;
                }
            }
            _ => {}
        }
    }
}

// ============================================================================
// Multi-Interface COM Object for DirectSoundFX DMOs
// ============================================================================

#[repr(C)]
struct DsEffectCom {
    unk_vtbl: *const usize,
    dmo_vtbl: *const usize,
    inplace_vtbl: *const usize,
    params_vtbl: *const usize,
    pinfo_vtbl: *const usize,
    fx_vtbl: *const usize,
    outer: *mut c_void,
    refs: AtomicU32,
    state: Mutex<EffectState>,
}

macro_rules! dsdmo_offset {
    ($from_fn:ident, $ptr_fn:ident, $field:ident) => {
        #[inline]
        unsafe fn $ptr_fn(base: *mut DsEffectCom) -> *mut c_void {
            (base as *mut u8).add(std::mem::offset_of!(DsEffectCom, $field)) as *mut c_void
        }
        #[inline]
        unsafe fn $from_fn(p: *mut c_void) -> *mut DsEffectCom {
            if p.is_null() {
                std::ptr::null_mut()
            } else {
                (p as *mut u8).sub(std::mem::offset_of!(DsEffectCom, $field)) as *mut DsEffectCom
            }
        }
    };
}

dsdmo_offset!(from_dmo, dmo_ptr, dmo_vtbl);
dsdmo_offset!(from_inplace, inplace_ptr, inplace_vtbl);
dsdmo_offset!(from_params, params_ptr, params_vtbl);
dsdmo_offset!(from_pinfo, pinfo_ptr, pinfo_vtbl);
dsdmo_offset!(from_fx, fx_ptr, fx_vtbl);

fn unk_vtbl() -> &'static [usize; 3] {
    static V: OnceLock<[usize; 3]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            inner_qi as *const () as usize,
            inner_add_ref as *const () as usize,
            inner_release as *const () as usize,
        ])
    })
}

fn dmo_vtbl() -> &'static [usize; 24] {
    static V: OnceLock<[usize; 24]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            eff_dmo_qi as *const () as usize,
            eff_dmo_add_ref as *const () as usize,
            eff_dmo_release as *const () as usize,
            eff_get_stream_count as *const () as usize,
            eff_get_in_stream_info as *const () as usize,
            eff_get_out_stream_info as *const () as usize,
            eff_get_type as *const () as usize,
            eff_get_type as *const () as usize,
            eff_set_input_type as *const () as usize,
            eff_set_output_type as *const () as usize,
            eff_get_current_type as *const () as usize,
            eff_get_current_type as *const () as usize,
            eff_get_in_size_info as *const () as usize,
            eff_get_out_size_info as *const () as usize,
            eff_get_max_latency as *const () as usize,
            eff_set_max_latency as *const () as usize,
            eff_flush as *const () as usize,
            eff_discontinuity as *const () as usize,
            eff_alloc_streaming as *const () as usize,
            eff_free_streaming as *const () as usize,
            eff_get_input_status as *const () as usize,
            eff_process_input as *const () as usize,
            eff_process_output as *const () as usize,
            eff_lock as *const () as usize,
        ])
    })
}

fn inplace_vtbl() -> &'static [usize; 6] {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            inp_qi as *const () as usize,
            inp_add_ref as *const () as usize,
            inp_release as *const () as usize,
            inp_process as *const () as usize,
            inp_clone as *const () as usize,
            inp_get_latency as *const () as usize,
        ])
    })
}

fn params_vtbl() -> &'static [usize; 8] {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            mp_qi as *const () as usize,
            mp_add_ref as *const () as usize,
            mp_release as *const () as usize,
            mp_get_param as *const () as usize,
            crate::bridge_entry!(mp_set_param_impl) as usize,
            mp_add_envelope as *const () as usize,
            mp_flush_envelope as *const () as usize,
            mp_set_time_format as *const () as usize,
        ])
    })
}

fn pinfo_vtbl() -> &'static [usize; 9] {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            mpi_qi as *const () as usize,
            mpi_add_ref as *const () as usize,
            mpi_release as *const () as usize,
            mpi_get_param_count as *const () as usize,
            mpi_get_param_info as *const () as usize,
            mpi_get_param_text as *const () as usize,
            mpi_get_num_time_formats as *const () as usize,
            mpi_get_supported_time_format as *const () as usize,
            mpi_get_current_time_format as *const () as usize,
        ])
    })
}

fn fx_std_vtbl() -> &'static [usize; 5] {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            fx_qi as *const () as usize,
            fx_add_ref as *const () as usize,
            fx_release as *const () as usize,
            fx_set_all_parameters as *const () as usize,
            fx_get_all_parameters as *const () as usize,
        ])
    })
}

fn fx_i3dl2_vtbl() -> &'static [usize; 9] {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            fx_qi as *const () as usize,
            fx_add_ref as *const () as usize,
            fx_release as *const () as usize,
            fx_set_all_parameters as *const () as usize,
            fx_get_all_parameters as *const () as usize,
            fx_i3dl2_set_preset as *const () as usize,
            fx_i3dl2_get_preset as *const () as usize,
            fx_i3dl2_set_quality as *const () as usize,
            fx_i3dl2_get_quality as *const () as usize,
        ])
    })
}

unsafe fn outer_qi(base: *mut DsEffectCom, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if base.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let outer = (*base).outer;
    if outer == base as *mut c_void {
        inner_qi(base, riid, ppv)
    } else {
        com_call_qi(outer, riid, ppv)
    }
}
unsafe fn outer_add_ref(base: *mut DsEffectCom) -> u32 {
    if base.is_null() {
        return 0;
    }
    let outer = (*base).outer;
    if outer == base as *mut c_void { inner_add_ref(base) } else { com_call_add_ref(outer) }
}
unsafe fn outer_release(base: *mut DsEffectCom) -> u32 {
    if base.is_null() {
        return 0;
    }
    let outer = (*base).outer;
    if outer == base as *mut c_void { inner_release(base) } else { com_call_release(outer) }
}

unsafe extern "win64" fn inner_qi(
    this: *mut DsEffectCom,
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
    let fx_iid = (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).kind.iface_iid();
    let target = if iid == IID_IUnknown {
        this as *mut c_void
    } else if iid == IID_IMediaObject {
        dmo_ptr(this)
    } else if iid == IID_IMediaObjectInPlace {
        inplace_ptr(this)
    } else if iid == IID_IMediaParams {
        params_ptr(this)
    } else if iid == IID_IMediaParamInfo {
        pinfo_ptr(this)
    } else if iid == fx_iid {
        fx_ptr(this)
    } else {
        return E_NOINTERFACE;
    };
    if iid == IID_IUnknown {
        inner_add_ref(this);
    } else {
        outer_add_ref(this);
    }
    std::ptr::write_unaligned(ppv, target);
    S_OK
}

unsafe extern "win64" fn inner_add_ref(this: *mut DsEffectCom) -> u32 {
    if this.is_null() { return 0; }
    (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn inner_release(this: *mut DsEffectCom) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn alloc_effect(kind: EffectKind, outer: *mut c_void, state: EffectState) -> *mut DsEffectCom {
    let fx_v = if kind == EffectKind::I3dl2Reverb {
        fx_i3dl2_vtbl().as_ptr()
    } else {
        fx_std_vtbl().as_ptr()
    };
    let obj = Box::into_raw(Box::new(DsEffectCom {
        unk_vtbl: unk_vtbl().as_ptr(),
        dmo_vtbl: dmo_vtbl().as_ptr(),
        inplace_vtbl: inplace_vtbl().as_ptr(),
        params_vtbl: params_vtbl().as_ptr(),
        pinfo_vtbl: pinfo_vtbl().as_ptr(),
        fx_vtbl: fx_v,
        outer: std::ptr::null_mut(),
        refs: AtomicU32::new(1),
        state: Mutex::new(state),
    }));
    (*obj).outer = if outer.is_null() { obj as *mut c_void } else { outer };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    obj
}

// --- IMediaObject methods ---

unsafe extern "win64" fn eff_dmo_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn eff_dmo_add_ref(this: *mut c_void) -> u32 {
    outer_add_ref(from_dmo(this))
}
unsafe extern "win64" fn eff_dmo_release(this: *mut c_void) -> u32 {
    outer_release(from_dmo(this))
}

unsafe extern "win64" fn eff_get_stream_count(this: *mut c_void, i: *mut u32, o: *mut u32) -> HRESULT {
    if this.is_null() || i.is_null() || o.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(i, 1);
    std::ptr::write_unaligned(o, 1);
    S_OK
}
unsafe extern "win64" fn eff_get_in_stream_info(this: *mut c_void, idx: u32, f: *mut u32) -> HRESULT {
    if this.is_null() || f.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    std::ptr::write_unaligned(f, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}
unsafe extern "win64" fn eff_get_out_stream_info(this: *mut c_void, idx: u32, f: *mut u32) -> HRESULT {
    if this.is_null() || f.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    std::ptr::write_unaligned(f, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}
unsafe extern "win64" fn eff_get_type(
    this: *mut c_void,
    idx: u32,
    tidx: u32,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if tidx >= 2 { return DMO_E_NO_MORE_ITEMS; }
    if pmt.is_null() { return S_OK; }
    let sub = if tidx == 0 { MEDIASUBTYPE_IEEE_FLOAT } else { MEDIASUBTYPE_PCM };
    std::ptr::write_unaligned(
        pmt,
        DmoMediaType {
            majortype: MEDIATYPE_AUDIO,
            subtype: sub,
            fixed_size_samples: 1,
            temporal_compression: 0,
            sample_size: 0,
            formattype: Guid::ZERO,
            p_unk: std::ptr::null_mut(),
            cb_format: 0,
            pb_format: std::ptr::null_mut(),
        },
    );
    S_OK
}

unsafe fn validate_effect_type(pmt: *const DmoMediaType) -> Result<WaveFmt, HRESULT> {
    if pmt.is_null() {
        return Err(E_POINTER);
    }
    let mt = std::ptr::read_unaligned(pmt);
    if mt.majortype != MEDIATYPE_AUDIO
        || (mt.subtype != MEDIASUBTYPE_PCM && mt.subtype != MEDIASUBTYPE_IEEE_FLOAT)
        || mt.formattype != FORMAT_WAVEFORMATEX
        || mt.pb_format.is_null()
        || (mt.cb_format as usize) < std::mem::size_of::<WaveFmt>()
    {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let wfx = std::ptr::read_unaligned(mt.pb_format as *const WaveFmt);
    let tag = wfx.format_tag;
    let bps = wfx.bits_per_sample;
    let ch = wfx.channels;
    let valid = match tag {
        WAVE_FORMAT_PCM => bps == 8 || bps == 16,
        WAVE_FORMAT_IEEE_FLOAT => bps == 32,
        _ => false,
    };
    if !valid || (ch != 1 && ch != 2) || wfx.samples_per_sec == 0 {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    Ok(wfx)
}

unsafe extern "win64" fn eff_set_input_type(
    this: *mut c_void,
    idx: u32,
    pmt: *const DmoMediaType,
    flags: u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        st.format = None;
        st.output_set = false;
        st.flush();
        return S_OK;
    }
    let wfx = match validate_effect_type(pmt) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    st.format = Some(wfx);
    st.flush();
    S_OK
}

unsafe extern "win64" fn eff_set_output_type(
    this: *mut c_void,
    idx: u32,
    pmt: *const DmoMediaType,
    flags: u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).output_set = false;
        return S_OK;
    }
    let wfx = match validate_effect_type(pmt) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(cur) = st.format else {
        return DMO_E_TYPE_NOT_ACCEPTED;
    };
    if cur != wfx {
        return DMO_E_TYPE_NOT_ACCEPTED;
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        st.output_set = true;
    }
    S_OK
}

unsafe extern "win64" fn eff_get_current_type(
    this: *mut c_void,
    idx: u32,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || pmt.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let Some(wfx) = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).format else {
        return DMO_E_TYPE_NOT_SET;
    };
    let mem = CoTaskMemAlloc(std::mem::size_of::<WaveFmt>()) as *mut u8;
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(mem as *mut WaveFmt, wfx);
    let sub = if wfx.format_tag == WAVE_FORMAT_IEEE_FLOAT {
        MEDIASUBTYPE_IEEE_FLOAT
    } else {
        MEDIASUBTYPE_PCM
    };
    std::ptr::write_unaligned(
        pmt,
        DmoMediaType {
            majortype: MEDIATYPE_AUDIO,
            subtype: sub,
            fixed_size_samples: 1,
            temporal_compression: 0,
            sample_size: wfx.block_align as u32,
            formattype: FORMAT_WAVEFORMATEX,
            p_unk: std::ptr::null_mut(),
            cb_format: std::mem::size_of::<WaveFmt>() as u32,
            pb_format: mem,
        },
    );
    S_OK
}

unsafe extern "win64" fn eff_get_in_size_info(
    this: *mut c_void,
    idx: u32,
    sz: *mut u32,
    la: *mut u32,
    al: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || sz.is_null() || la.is_null() || al.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let Some(wfx) = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).format else {
        return DMO_E_TYPE_NOT_SET;
    };
    std::ptr::write_unaligned(sz, wfx.block_align as u32);
    std::ptr::write_unaligned(la, 0);
    std::ptr::write_unaligned(al, 1);
    S_OK
}

unsafe extern "win64" fn eff_get_out_size_info(
    this: *mut c_void,
    idx: u32,
    sz: *mut u32,
    al: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || sz.is_null() || al.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let Some(wfx) = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).format else {
        return DMO_E_TYPE_NOT_SET;
    };
    std::ptr::write_unaligned(sz, wfx.block_align as u32);
    std::ptr::write_unaligned(al, 1);
    S_OK
}

unsafe extern "win64" fn eff_get_max_latency(_this: *mut c_void, idx: u32, lat: *mut i64) -> HRESULT {
    if lat.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    std::ptr::write_unaligned(lat, 0);
    S_OK
}
unsafe extern "win64" fn eff_set_max_latency(_this: *mut c_void, idx: u32, _lat: i64) -> HRESULT {
    if idx != 0 { DMO_E_INVALIDSTREAMINDEX } else { S_OK }
}
unsafe extern "win64" fn eff_flush(this: *mut c_void) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() { return E_POINTER; }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).flush();
    S_OK
}
unsafe extern "win64" fn eff_discontinuity(_this: *mut c_void, idx: u32) -> HRESULT {
    if idx != 0 { DMO_E_INVALIDSTREAMINDEX } else { S_OK }
}
unsafe extern "win64" fn eff_alloc_streaming(_this: *mut c_void) -> HRESULT { S_OK }
unsafe extern "win64" fn eff_free_streaming(_this: *mut c_void) -> HRESULT { S_OK }
unsafe extern "win64" fn eff_get_input_status(this: *mut c_void, idx: u32, f: *mut u32) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || f.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(f, if st.pending_buf.is_empty() { DMO_INPUT_STATUSF_ACCEPT_DATA } else { 0 });
    S_OK
}
unsafe extern "win64" fn eff_process_input(
    this: *mut c_void,
    idx: u32,
    buf: *mut c_void,
    _flags: u32,
    _ts: i64,
    _len: i64,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || buf.is_null() { return E_POINTER; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut n: u32 = 0;
    let hr = com_call_slot_raw(buf, 5, &[&mut ptr as *mut _ as u64, &mut n as *mut _ as u64])
        .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 { return hr; }
    let mut bytes = if ptr.is_null() || n == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr, n as usize).to_vec()
    };
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.format.is_none() { return DMO_E_TYPE_NOT_SET; }
    if !st.pending_buf.is_empty() { return DMO_E_NOTACCEPTING; }
    st.process_bytes_in_place(&mut bytes, false);
    st.pending_buf = bytes;
    S_OK
}
unsafe extern "win64" fn eff_process_output(
    this: *mut c_void,
    _flags: u32,
    count: u32,
    buffers: *mut DmoOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || buffers.is_null() { return E_POINTER; }
    if count != 1 { return E_INVALIDARG; }
    if !status.is_null() { std::ptr::write_unaligned(status, 0); }
    let mut desc = std::ptr::read_unaligned(buffers);
    if desc.p_buffer.is_null() {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        let had = !st.pending_buf.is_empty();
        st.pending_buf.clear();
        return if had { S_OK } else { S_FALSE };
    }
    let mut max_len: u32 = 0;
    let _ = com_call_slot_raw(desc.p_buffer, 4, &[&mut max_len as *mut _ as u64]);
    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    let mut cur_len: u32 = 0;
    let hr = com_call_slot_raw(
        desc.p_buffer,
        5,
        &[&mut dst_ptr as *mut _ as u64, &mut cur_len as *mut _ as u64],
    )
    .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 { return hr; }
    let chunk: Vec<u8> = {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        let take = (max_len as usize).min(st.pending_buf.len());
        st.pending_buf.drain(..take).collect()
    };
    if !chunk.is_empty() && !dst_ptr.is_null() {
        std::ptr::copy_nonoverlapping(chunk.as_ptr(), dst_ptr, chunk.len());
    }
    let _ = com_call_slot_raw(desc.p_buffer, 3, &[chunk.len() as u64]);
    desc.dw_status = if chunk.is_empty() { 0 } else { DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT };
    std::ptr::write_unaligned(buffers, desc);
    if chunk.is_empty() { S_FALSE } else { S_OK }
}
unsafe extern "win64" fn eff_lock(_this: *mut c_void, _lock: i32) -> HRESULT { S_OK }

// --- IMediaObjectInPlace methods ---

unsafe extern "win64" fn inp_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_inplace(this), riid, ppv)
}
unsafe extern "win64" fn inp_add_ref(this: *mut c_void) -> u32 { outer_add_ref(from_inplace(this)) }
unsafe extern "win64" fn inp_release(this: *mut c_void) -> u32 { outer_release(from_inplace(this)) }

unsafe extern "win64" fn inp_process(
    this: *mut c_void,
    ul_size: u32,
    p_data: *mut u8,
    _ref_time_start: i64,
    dw_flags: u32,
) -> HRESULT {
    let base = from_inplace(this);
    if base.is_null() || (ul_size > 0 && p_data.is_null()) {
        return E_POINTER;
    }
    if ul_size == 0 {
        return S_OK;
    }
    let mut bytes = std::slice::from_raw_parts(p_data, ul_size as usize).to_vec();
    {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        st.process_bytes_in_place(&mut bytes, (dw_flags & DMO_INPLACE_ZERO) != 0);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_data, bytes.len());
    S_OK
}

unsafe extern "win64" fn inp_clone(this: *mut c_void, pp_out: *mut *mut c_void) -> HRESULT {
    if pp_out.is_null() { return E_POINTER; }
    write_null_out(pp_out);
    let base = from_inplace(this);
    if base.is_null() { return E_POINTER; }
    let cloned_state = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let kind = cloned_state.kind;
    let obj = alloc_effect(kind, std::ptr::null_mut(), cloned_state);
    std::ptr::write_unaligned(pp_out, inplace_ptr(obj));
    S_OK
}

unsafe extern "win64" fn inp_get_latency(this: *mut c_void, lat: *mut i64) -> HRESULT {
    if this.is_null() || lat.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(lat, 0);
    S_OK
}

// --- IMediaParams & IMediaParamInfo methods ---

unsafe extern "win64" fn mp_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_params(this), riid, ppv)
}
unsafe extern "win64" fn mp_add_ref(this: *mut c_void) -> u32 { outer_add_ref(from_params(this)) }
unsafe extern "win64" fn mp_release(this: *mut c_void) -> u32 { outer_release(from_params(this)) }

unsafe extern "win64" fn mp_get_param(this: *mut c_void, index: u32, out: *mut f32) -> HRESULT {
    let base = from_params(this);
    if base.is_null() || out.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.params.get_param_f32(index) {
        Some(v) => {
            std::ptr::write_unaligned(out, v);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn mp_set_param_impl(this: *mut c_void, index: u32, data: f32) -> HRESULT {
    let base = from_params(this);
    if base.is_null() { return E_POINTER; }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.params.set_param_f32(index, data) { S_OK } else { E_INVALIDARG }
}
crate::win64_bridge!(fn mp_set_param_impl(*mut c_void, u32, f32) -> HRESULT);

unsafe extern "win64" fn mp_add_envelope(
    this: *mut c_void,
    index: u32,
    count: u32,
    segments: *const c_void,
) -> HRESULT {
    let base = from_params(this);
    if base.is_null() || (count > 0 && segments.is_null()) { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if index >= st.params.param_count() { E_INVALIDARG } else { S_OK }
}

unsafe extern "win64" fn mp_flush_envelope(
    this: *mut c_void,
    index: u32,
    _start: i64,
    _end: i64,
) -> HRESULT {
    let base = from_params(this);
    if base.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if index >= st.params.param_count() { E_INVALIDARG } else { S_OK }
}

unsafe extern "win64" fn mp_set_time_format(
    this: *mut c_void,
    guid_ptr: *const Guid,
    time_data: u32,
) -> HRESULT {
    let base = from_params(this);
    if base.is_null() || guid_ptr.is_null() { return E_POINTER; }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    st.time_format = std::ptr::read_unaligned(guid_ptr);
    st.time_data = time_data;
    S_OK
}

unsafe extern "win64" fn mpi_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_pinfo(this), riid, ppv)
}
unsafe extern "win64" fn mpi_add_ref(this: *mut c_void) -> u32 { outer_add_ref(from_pinfo(this)) }
unsafe extern "win64" fn mpi_release(this: *mut c_void) -> u32 { outer_release(from_pinfo(this)) }

unsafe extern "win64" fn mpi_get_param_count(this: *mut c_void, count: *mut u32) -> HRESULT {
    let base = from_pinfo(this);
    if base.is_null() || count.is_null() { return E_POINTER; }
    let c = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).params.param_count();
    std::ptr::write_unaligned(count, c);
    S_OK
}
unsafe extern "win64" fn mpi_get_param_info(
    this: *mut c_void,
    index: u32,
    info: *mut MpParamInfo,
) -> HRESULT {
    let base = from_pinfo(this);
    if base.is_null() || info.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(val) = st.params.get_param_f32(index) else {
        return E_INVALIDARG;
    };
    let mut out = MpParamInfo {
        mp_type: 1, // MPT_FLOAT
        mop_caps: 0x1F,
        min_value: -10000.0,
        max_value: 20000.0,
        neutral_value: val,
        unit_text: [0; 32],
        label: [0; 32],
    };
    let lbl = format!("Param{index}");
    for (dst, u) in out.label.iter_mut().take(31).zip(lbl.encode_utf16()) {
        *dst = u;
    }
    std::ptr::write_unaligned(info, out);
    S_OK
}
unsafe extern "win64" fn mpi_get_param_text(
    this: *mut c_void,
    index: u32,
    text: *mut *mut u16,
) -> HRESULT {
    if text.is_null() { return E_POINTER; }
    write_null_out(text);
    let base = from_pinfo(this);
    if base.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if index >= st.params.param_count() { return E_INVALIDARG; }
    let s = format!("Param{index}\0\0");
    let units: Vec<u16> = s.encode_utf16().collect();
    let mem = CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if mem.is_null() { return E_OUTOFMEMORY; }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), u);
    }
    std::ptr::write_unaligned(text, mem);
    S_OK
}
unsafe extern "win64" fn mpi_get_num_time_formats(this: *mut c_void, count: *mut u32) -> HRESULT {
    if this.is_null() || count.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(count, 1);
    S_OK
}
unsafe extern "win64" fn mpi_get_supported_time_format(
    this: *mut c_void,
    index: u32,
    out: *mut Guid,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    if index != 0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, GUID_TIME_REFERENCE);
    S_OK
}
unsafe extern "win64" fn mpi_get_current_time_format(
    this: *mut c_void,
    out_guid: *mut Guid,
    out_data: *mut u32,
) -> HRESULT {
    let base = from_pinfo(this);
    if base.is_null() || out_guid.is_null() || out_data.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out_guid, st.time_format);
    std::ptr::write_unaligned(out_data, st.time_data);
    S_OK
}

// --- IDirectSoundFX* parameter methods ---

unsafe extern "win64" fn fx_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_fx(this), riid, ppv)
}
unsafe extern "win64" fn fx_add_ref(this: *mut c_void) -> u32 { outer_add_ref(from_fx(this)) }
unsafe extern "win64" fn fx_release(this: *mut c_void) -> u32 { outer_release(from_fx(this)) }

unsafe extern "win64" fn fx_set_all_parameters(this: *mut c_void, p_raw: *const c_void) -> HRESULT {
    let base = from_fx(this);
    if base.is_null() || p_raw.is_null() { return E_POINTER; }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    match &mut st.params {
        EffectParams::Gargle(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxGargle);
            if !(1..=1000).contains(&p.rate_hz) || p.wave_shape > 1 { return E_INVALIDARG; }
            *dst = p;
        }
        EffectParams::Chorus(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxChorus);
            if !(0.0..=100.0).contains(&p.wet_dry_mix)
                || !(0.0..=100.0).contains(&p.depth)
                || !(-99.0..=99.0).contains(&p.feedback)
                || !(0.0..=10.0).contains(&p.frequency)
                || !(0..=1).contains(&p.waveform)
                || !(0.0..=20.0).contains(&p.delay)
                || !(0..=4).contains(&p.phase)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::Flanger(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxFlanger);
            if !(0.0..=100.0).contains(&p.wet_dry_mix)
                || !(0.0..=100.0).contains(&p.depth)
                || !(-99.0..=99.0).contains(&p.feedback)
                || !(0.0..=10.0).contains(&p.frequency)
                || !(0..=1).contains(&p.waveform)
                || !(0.0..=4.0).contains(&p.delay)
                || !(0..=4).contains(&p.phase)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::Echo(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxEcho);
            if !(0.0..=100.0).contains(&p.wet_dry_mix)
                || !(0.0..=100.0).contains(&p.feedback)
                || !(1.0..=2000.0).contains(&p.left_delay)
                || !(1.0..=2000.0).contains(&p.right_delay)
                || !(0..=1).contains(&p.pan_delay)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::Distortion(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxDistortion);
            if !(-60.0..=0.0).contains(&p.gain)
                || !(0.0..=100.0).contains(&p.edge)
                || !(100.0..=8000.0).contains(&p.post_eq_center_frequency)
                || !(100.0..=8000.0).contains(&p.post_eq_bandwidth)
                || !(100.0..=8000.0).contains(&p.pre_lowpass_cutoff)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::Compressor(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxCompressor);
            if !(-60.0..=60.0).contains(&p.gain)
                || !(0.01..=500.0).contains(&p.attack)
                || !(50.0..=3000.0).contains(&p.release)
                || !(-60.0..=0.0).contains(&p.threshold)
                || !(1.0..=100.0).contains(&p.ratio)
                || !(0.0..=4.0).contains(&p.predelay)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::ParamEq(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxParamEq);
            if !(80.0..=16000.0).contains(&p.center)
                || !(1.0..=36.0).contains(&p.bandwidth)
                || !(-15.0..=15.0).contains(&p.gain)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::WavesReverb(dst) => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxWavesReverb);
            if !(-96.0..=0.0).contains(&p.in_gain)
                || !(-96.0..=0.0).contains(&p.reverb_mix)
                || !(0.001..=3000.0).contains(&p.reverb_time)
                || !(0.001..=0.999).contains(&p.high_freq_rt_ratio)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
        EffectParams::I3dl2Reverb { params: dst, .. } => {
            let p = std::ptr::read_unaligned(p_raw as *const DsfxI3dl2Reverb);
            if !(-10000..=0).contains(&p.room)
                || !(-10000..=0).contains(&p.room_hf)
                || !(0.0..=10.0).contains(&p.room_rolloff_factor)
                || !(0.1..=20.0).contains(&p.decay_time)
                || !(0.1..=2.0).contains(&p.decay_hf_ratio)
                || !(-10000..=1000).contains(&p.reflections)
                || !(0.0..=0.3).contains(&p.reflections_delay)
                || !(-10000..=2000).contains(&p.reverb)
                || !(0.0..=0.1).contains(&p.reverb_delay)
                || !(0.0..=100.0).contains(&p.diffusion)
                || !(0.0..=100.0).contains(&p.density)
                || !(20.0..=20000.0).contains(&p.hf_reference)
            {
                return E_INVALIDARG;
            }
            *dst = p;
        }
    }
    S_OK
}

unsafe extern "win64" fn fx_get_all_parameters(this: *mut c_void, p_raw: *mut c_void) -> HRESULT {
    let base = from_fx(this);
    if base.is_null() || p_raw.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    match &st.params {
        EffectParams::Gargle(p) => std::ptr::write_unaligned(p_raw as *mut DsfxGargle, *p),
        EffectParams::Chorus(p) => std::ptr::write_unaligned(p_raw as *mut DsfxChorus, *p),
        EffectParams::Flanger(p) => std::ptr::write_unaligned(p_raw as *mut DsfxFlanger, *p),
        EffectParams::Echo(p) => std::ptr::write_unaligned(p_raw as *mut DsfxEcho, *p),
        EffectParams::Distortion(p) => std::ptr::write_unaligned(p_raw as *mut DsfxDistortion, *p),
        EffectParams::Compressor(p) => std::ptr::write_unaligned(p_raw as *mut DsfxCompressor, *p),
        EffectParams::ParamEq(p) => std::ptr::write_unaligned(p_raw as *mut DsfxParamEq, *p),
        EffectParams::WavesReverb(p) => std::ptr::write_unaligned(p_raw as *mut DsfxWavesReverb, *p),
        EffectParams::I3dl2Reverb { params, .. } => {
            std::ptr::write_unaligned(p_raw as *mut DsfxI3dl2Reverb, *params)
        }
    }
    S_OK
}

unsafe extern "win64" fn fx_i3dl2_set_preset(this: *mut c_void, preset: u32) -> HRESULT {
    let base = from_fx(this);
    if base.is_null() { return E_POINTER; }
    let Some(&p) = I3DL2_PRESETS.get(preset as usize) else {
        return E_INVALIDARG;
    };
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if let EffectParams::I3dl2Reverb { params, preset: pr, .. } = &mut st.params {
        *params = p;
        *pr = preset;
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn fx_i3dl2_get_preset(this: *mut c_void, out: *mut u32) -> HRESULT {
    let base = from_fx(this);
    if base.is_null() || out.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if let EffectParams::I3dl2Reverb { preset, .. } = st.params {
        std::ptr::write_unaligned(out, preset);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn fx_i3dl2_set_quality(this: *mut c_void, quality: i32) -> HRESULT {
    let base = from_fx(this);
    if base.is_null() { return E_POINTER; }
    if !(0..=3).contains(&quality) { return E_INVALIDARG; }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if let EffectParams::I3dl2Reverb { quality: q, .. } = &mut st.params {
        *q = quality;
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn fx_i3dl2_get_quality(this: *mut c_void, out: *mut i32) -> HRESULT {
    let base = from_fx(this);
    if base.is_null() || out.is_null() { return E_POINTER; }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if let EffectParams::I3dl2Reverb { quality, .. } = st.params {
        std::ptr::write_unaligned(out, quality);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

// ============================================================================
// Class Factory & Public DLL Exports
// ============================================================================

struct DsDmoFactory {
    kind: EffectKind,
}
type PDsFactory = *mut ComObj<DsDmoFactory>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DsDmoFactory> as *const () as usize,
            com_release::<DsDmoFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PDsFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PDsFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if !outer.is_null() && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    let kind = ComObj::inner(this).kind;
    let obj = alloc_effect(kind, outer, EffectState::new(kind));
    let hr = inner_qi(obj, &iid, ppv);
    inner_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PDsFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn effect_kind_for_clsid(clsid: &Guid) -> Option<EffectKind> {
    if *clsid == GUID_DSFX_STANDARD_CHORUS { Some(EffectKind::Chorus) }
    else if *clsid == GUID_DSFX_STANDARD_COMPRESSOR { Some(EffectKind::Compressor) }
    else if *clsid == GUID_DSFX_STANDARD_DISTORTION { Some(EffectKind::Distortion) }
    else if *clsid == GUID_DSFX_STANDARD_ECHO { Some(EffectKind::Echo) }
    else if *clsid == GUID_DSFX_STANDARD_FLANGER { Some(EffectKind::Flanger) }
    else if *clsid == GUID_DSFX_STANDARD_GARGLE { Some(EffectKind::Gargle) }
    else if *clsid == GUID_DSFX_STANDARD_PARAMEQ { Some(EffectKind::ParamEq) }
    else if *clsid == GUID_DSFX_WAVES_REVERB { Some(EffectKind::WavesReverb) }
    else if *clsid == GUID_DSFX_STANDARD_I3DL2REVERB { Some(EffectKind::I3dl2Reverb) }
    else { None }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_POINTER; };
    let Some(kind) = effect_kind_for_clsid(&clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtable(), DsDmoFactory { kind });
    let hr = cf_qi(cf, riid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

const ALL_EFFECTS: &[(&str, Guid)] = &[
    ("DirectSound Chorus DMO", GUID_DSFX_STANDARD_CHORUS),
    ("DirectSound Compressor DMO", GUID_DSFX_STANDARD_COMPRESSOR),
    ("DirectSound Distortion DMO", GUID_DSFX_STANDARD_DISTORTION),
    ("DirectSound Echo DMO", GUID_DSFX_STANDARD_ECHO),
    ("DirectSound Flanger DMO", GUID_DSFX_STANDARD_FLANGER),
    ("DirectSound Gargle DMO", GUID_DSFX_STANDARD_GARGLE),
    ("DirectSound ParamEq DMO", GUID_DSFX_STANDARD_PARAMEQ),
    ("DirectSound WavesReverb DMO", GUID_DSFX_WAVES_REVERB),
    ("DirectSound I3DL2Reverb DMO", GUID_DSFX_STANDARD_I3DL2REVERB),
];

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    let types = [
        DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_PCM },
        DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_IEEE_FLOAT },
    ];
    for &(name, clsid) in ALL_EFFECTS {
        let w = to_wide_z(name);
        let hr = DMORegister(
            w.as_ptr(),
            &clsid,
            &DMOCATEGORY_AUDIO_EFFECT,
            0,
            types.len() as u32,
            types.as_ptr(),
            types.len() as u32,
            types.as_ptr(),
        );
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    for &(_, clsid) in ALL_EFFECTS {
        let _ = DMOUnregister(&clsid, &DMOCATEGORY_AUDIO_EFFECT);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_nine_dsfx_clsids_create_and_qi() {
        unsafe {
            let cases: &[(Guid, Guid)] = &[
                (GUID_DSFX_STANDARD_CHORUS, IID_IDirectSoundFXChorus),
                (GUID_DSFX_STANDARD_COMPRESSOR, IID_IDirectSoundFXCompressor),
                (GUID_DSFX_STANDARD_DISTORTION, IID_IDirectSoundFXDistortion),
                (GUID_DSFX_STANDARD_ECHO, IID_IDirectSoundFXEcho),
                (GUID_DSFX_STANDARD_FLANGER, IID_IDirectSoundFXFlanger),
                (GUID_DSFX_STANDARD_GARGLE, IID_IDirectSoundFXGargle),
                (GUID_DSFX_STANDARD_PARAMEQ, IID_IDirectSoundFXParamEq),
                (GUID_DSFX_WAVES_REVERB, IID_IDirectSoundFXWavesReverb),
                (GUID_DSFX_STANDARD_I3DL2REVERB, IID_IDirectSoundFXI3DL2Reverb),
            ];
            for &(clsid, iid) in cases {
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf), S_OK);
                let mut fx: *mut c_void = std::ptr::null_mut();
                assert_eq!(cf_create_instance(cf as PDsFactory, std::ptr::null_mut(), &iid, &mut fx), S_OK);
                assert!(!fx.is_null());
                let mut dmo: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(fx, &IID_IMediaObject, &mut dmo), S_OK);
                let mut inp: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(fx, &IID_IMediaObjectInPlace, &mut inp), S_OK);
                com_call_release(inp);
                com_call_release(dmo);
                com_call_release(fx);
                com_call_release(cf);
            }
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut cf), CLASS_E_CLASSNOTAVAILABLE);
        }
    }

    #[test]
    fn i3dl2_presets_and_parameq_inplace_processing() {
        unsafe {
            // Test I3DL2Reverb preset + quality
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&GUID_DSFX_STANDARD_I3DL2REVERB, &IID_IClassFactory, &mut cf), S_OK);
            let mut rev: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf as PDsFactory, std::ptr::null_mut(), &IID_IDirectSoundFXI3DL2Reverb, &mut rev), S_OK);
            com_call_release(cf);

            assert_eq!(fx_i3dl2_set_preset(rev, 9), S_OK); // CAVE
            let mut got_p = 0u32;
            assert_eq!(fx_i3dl2_get_preset(rev, &mut got_p), S_OK);
            assert_eq!(got_p, 9);
            let mut params = DsfxI3dl2Reverb::default();
            assert_eq!(fx_get_all_parameters(rev, &mut params as *mut _ as *mut c_void), S_OK);
            assert!((params.decay_time - 2.91).abs() < 1e-4);
            assert_eq!(fx_i3dl2_set_quality(rev, 3), S_OK);
            assert_eq!(fx_i3dl2_set_quality(rev, 4), E_INVALIDARG);
            com_call_release(rev);

            // Test ParamEq in-place f32 processing
            let mut cf2: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&GUID_DSFX_STANDARD_PARAMEQ, &IID_IClassFactory, &mut cf2), S_OK);
            let mut dmo: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf2 as PDsFactory, std::ptr::null_mut(), &IID_IMediaObject, &mut dmo), S_OK);
            com_call_release(cf2);

            let mut wfx = WaveFmt {
                format_tag: WAVE_FORMAT_IEEE_FLOAT,
                channels: 2,
                samples_per_sec: 48_000,
                avg_bytes_per_sec: 48_000 * 8,
                block_align: 8,
                bits_per_sample: 32,
                cb_size: 0,
            };
            let mt = DmoMediaType {
                majortype: MEDIATYPE_AUDIO,
                subtype: MEDIASUBTYPE_IEEE_FLOAT,
                fixed_size_samples: 1,
                temporal_compression: 0,
                sample_size: 8,
                formattype: FORMAT_WAVEFORMATEX,
                p_unk: std::ptr::null_mut(),
                cb_format: std::mem::size_of::<WaveFmt>() as u32,
                pb_format: &mut wfx as *mut WaveFmt as *mut u8,
            };
            assert_eq!(eff_set_input_type(dmo, 0, &mt, 0), S_OK);
            assert_eq!(eff_set_output_type(dmo, 0, &mt, 0), S_OK);

            let mut eq: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dmo, &IID_IDirectSoundFXParamEq, &mut eq), S_OK);
            let eq_p = DsfxParamEq { center: 1000.0, bandwidth: 12.0, gain: 6.0 };
            assert_eq!(fx_set_all_parameters(eq, &eq_p as *const _ as *const c_void), S_OK);

            let mut inp: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dmo, &IID_IMediaObjectInPlace, &mut inp), S_OK);
            let mut audio = [0.25f32; 128];
            assert_eq!(
                inp_process(inp, (audio.len() * 4) as u32, audio.as_mut_ptr() as *mut u8, 0, 0),
                S_OK
            );
            assert!(audio.iter().all(|v| v.is_finite()));

            com_call_release(inp);
            com_call_release(eq);
            assert_eq!(com_call_release(dmo), 0);
        }
    }
}
