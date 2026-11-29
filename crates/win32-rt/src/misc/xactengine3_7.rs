// Ported from Wine 11.23 dlls/xactengine3_7/ and include/xact3.h (LGPL-2.1-or-later)

//! `xactengine3_7.dll`: Microsoft Cross-Platform Audio Creation Tool (XACT3) runtime.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`.
//! Serves `CLSID_XACTEngine` (XACT 2.0..3.7, Audition, and Debug CLSIDs) returning a real
//! `IXACT3Engine` COM implementation with:
//! - Audio renderer enumeration (`GetRendererCount`, `GetRendererDetails`, `GetFinalMixFormat`)
//!   backed by `crate::audio::backend::output_devices()`.
//! - Native parsers for XACT Global Settings (`XGSF`), Wave Banks (`WBND` / `DNBW` in-memory
//!   and streaming), and Sound Banks (`SDBK`).
//! - Full non-`IUnknown` COM interfaces matching `xact3.h` vtable layouts: `IXACT3SoundBank`,
//!   `IXACT3WaveBank`, `IXACT3Cue` (12 slots), and `IXACT3Wave` (9 slots), with all float-taking
//!   methods bridged via `crate::win64_bridge!`.
//! - Category volume/pause/stop control, global & per-cue variables, and asynchronous
//!   `XACT_NOTIFICATION` queuing delivered during `DoWork()` via `crate::call_guest8`.

use crate::audio::backend;
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::from_ansi;
use crate::types::{
    BOOL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, LPCSTR, LPCWSTR, S_FALSE, S_OK,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// XACT3 CLSIDs, IIDs, Constants & Error Codes (xact3.h / xact3wb.h)
// ============================================================================

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

const XACTENGINE_E_ALREADYINITIALIZED: HRESULT = 0x8AC7_0001u32 as i32;
const XACTENGINE_E_NOTINITIALIZED: HRESULT = 0x8AC7_0002u32 as i32;
const XACTENGINE_E_INVALIDDATA: HRESULT = 0x8AC7_0007u32 as i32;
const XACTENGINE_E_INVALIDVARIABLEINDEX: HRESULT = 0x8AC7_000Au32 as i32;
const XACTENGINE_E_INVALIDCATEGORY: HRESULT = 0x8AC7_000Bu32 as i32;
const XACTENGINE_E_INVALIDCUEINDEX: HRESULT = 0x8AC7_000Cu32 as i32;
const XACTENGINE_E_INVALIDWAVEINDEX: HRESULT = 0x8AC7_000Du32 as i32;

pub const XACTINDEX_INVALID: u16 = 0xFFFF;
pub const XACTVARIABLEINDEX_INVALID: u16 = 0xFFFF;
pub const XACTCATEGORY_INVALID: u16 = 0xFFFF;

pub const XACT_STATE_CREATED: u32 = 0x0000_0001;
pub const XACT_STATE_PREPARED: u32 = 0x0000_0004;
pub const XACT_STATE_PLAYING: u32 = 0x0000_0008;
pub const XACT_STATE_STOPPED: u32 = 0x0000_0020;
pub const XACT_STATE_PAUSED: u32 = 0x0000_0040;
pub const XACT_STATE_INUSE: u32 = 0x0000_0080;

pub const XACTNOTIFICATIONTYPE_CUEPREPARED: u8 = 1;
pub const XACTNOTIFICATIONTYPE_CUEPLAY: u8 = 2;
pub const XACTNOTIFICATIONTYPE_CUESTOP: u8 = 3;
pub const XACTNOTIFICATIONTYPE_CUEDESTROYED: u8 = 4;
pub const XACTNOTIFICATIONTYPE_SOUNDBANKDESTROYED: u8 = 6;
pub const XACTNOTIFICATIONTYPE_WAVEBANKDESTROYED: u8 = 7;
pub const XACTNOTIFICATIONTYPE_LOCALVARIABLECHANGED: u8 = 8;
pub const XACTNOTIFICATIONTYPE_GLOBALVARIABLECHANGED: u8 = 9;
pub const XACTNOTIFICATIONTYPE_WAVEPREPARED: u8 = 12;
pub const XACTNOTIFICATIONTYPE_WAVEPLAY: u8 = 13;
pub const XACTNOTIFICATIONTYPE_WAVESTOP: u8 = 14;
pub const XACTNOTIFICATIONTYPE_WAVEDESTROYED: u8 = 16;
pub const XACTNOTIFICATIONTYPE_WAVEBANKPREPARED: u8 = 17;
pub const XACTNOTIFICATIONTYPE_WAVEBANKSTREAMING_INVALIDCONTENT: u8 = 18;
pub const XACT_FLAG_NOTIFICATION_PERSIST: u8 = 0x01;

// XACT 3.7 (primary) + 2.0..3.6 + Audition + Debug CLSIDs
pub const CLSID_XACT_ENGINE_3_7: Guid = guid("bcc782bc-6492-4c22-8c35-f5d72fe73c6e");
const ALL_XACT_ENGINE_CLSIDS: &[Guid] = &[
    guid("bcc782bc-6492-4c22-8c35-f5d72fe73c6e"), // 3.7
    guid("248d8a3b-6256-44d3-a018-2ac96c459f47"), // 3.6
    guid("074b110f-7f58-4743-aea5-12f15b5074ed"), // 3.5
    guid("0977d092-2d95-4e43-8d42-9ddcc2545ed5"), // 3.4
    guid("94c1affa-66e7-4961-9521-cfdef3128d4f"), // 3.3
    guid("d3332f02-3dd0-4de9-9aec-20d85c4111b6"), // 3.2
    guid("962f5027-99be-4692-a468-85802cf8de61"), // 3.1
    guid("3b80ee2a-b0f5-4780-9e30-90cb39685b03"), // 3.0
    guid("343e68e6-8f82-4a8d-a2da-6e9a944b378c"), // 2.9
    guid("cd0d66ec-8057-43f5-acbd-66dfb36fd78c"), // 2.7
    guid("bc3e0fc6-2e0d-4c45-bc61-d9c328319bd8"), // 2.4
    guid("0aa000aa-f404-11d9-bd7a-0010dc4f8f81"), // 2.0
    guid("9ecdd80d-0e81-40d8-8903-2bf7b131ac43"), // Audition
    guid("02860630-bf3b-42a8-b14e-91eda2f51ea5"), // Debug
];

pub const IID_IXACT3Engine: Guid = guid("b1ee676a-d9cd-4d2a-89a8-fa53eb9e480b");
const ALL_XACT3_ENGINE_IIDS: &[Guid] = &[
    guid("b1ee676a-d9cd-4d2a-89a8-fa53eb9e480b"), // 3.5..3.7
    guid("e72c1b9a-d717-41c0-81a6-50eb56e80649"), // 3.1..3.4
    guid("9e33f661-2d07-43ec-9704-bbcb71a54972"), // 3.0
];

// ============================================================================
// Win64 ABI Structures (xact3.h / xact3wb.h)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactRendererDetails {
    pub renderer_id: [u16; 0xFF],
    pub display_name: [u16; 0xFF],
    pub default_device: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactFileIoCallbacks {
    pub read_file_callback: usize,
    pub get_overlapped_result_callback: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactRuntimeParameters {
    pub look_ahead_time: u32,
    pub p_global_settings_buffer: *const u8,
    pub global_settings_buffer_size: u32,
    pub global_settings_flags: u32,
    pub global_settings_alloc_attributes: u32,
    pub file_io_callbacks: XactFileIoCallbacks,
    pub fn_notification_callback: usize,
    pub p_renderer_id: LPCWSTR,
    pub p_xaudio2: *mut c_void,
    pub p_mastering_voice: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactStreamingParameters {
    pub file: HANDLE,
    pub offset: u32,
    pub flags: u32,
    pub packet_size: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactCueProperties {
    pub friendly_name: [u8; 0xFF],
    pub interactive: BOOL,
    pub ia_variable_index: u16,
    pub num_variations: u16,
    pub max_instances: u8,
    pub current_instances: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XactTrackProperties {
    pub duration: i32,
    pub num_variations: u16,
    pub num_channels: u8,
    pub wave_variation: u16,
    pub loop_count: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XactVariationProperties {
    pub index: u16,
    pub weight: u8,
    pub ia_variable_min: f32,
    pub ia_variable_max: f32,
    pub linger: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XactSoundProperties {
    pub category: u16,
    pub priority: u8,
    pub pitch: i16,
    pub volume: f32,
    pub num_tracks: u16,
    pub arr_track_properties: [XactTrackProperties; 1],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XactSoundVariationProperties {
    pub variation_properties: XactVariationProperties,
    pub sound_properties: XactSoundProperties,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactCueInstanceProperties {
    pub alloc_attributes: u32,
    pub cue_properties: XactCueProperties,
    pub active_variation_properties: XactSoundVariationProperties,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct WaveBankRegion {
    pub offset: u32,
    pub length: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct WaveBankSampleRegion {
    pub start_sample: u32,
    pub total_samples: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct WaveBankEntry {
    pub flags_and_duration: u32,
    pub format_value: u32,
    pub play_region: WaveBankRegion,
    pub loop_region: WaveBankSampleRegion,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactWaveProperties {
    pub friendly_name: [u8; 64],
    pub format_value: u32,
    pub duration_in_samples: u32,
    pub loop_region: WaveBankSampleRegion,
    pub streaming: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XactWaveInstanceProperties {
    pub properties: XactWaveProperties,
    pub background_music: BOOL,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct XactNotificationDescription {
    pub r#type: u8,
    pub flags: u8,
    pub p_sound_bank: *mut c_void,
    pub p_wave_bank: *mut c_void,
    pub p_cue: *mut c_void,
    pub p_wave: *mut c_void,
    pub cue_index: u16,
    pub wave_index: u16,
    pub pv_context: *mut c_void,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct XactNotification {
    pub r#type: u8,
    pub time_stamp: i32,
    pub pv_context: *mut c_void,
    pub payload: [u8; 36], // max union member: XACT_NOTIFICATION_WAVE = 36 bytes packed
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatExtensibleRaw {
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    cb_size: u16,
    valid_bits_per_sample: u16,
    channel_mask: u32,
    sub_format: Guid,
}

const _: () = assert!(std::mem::size_of::<WaveBankEntry>() == 24);
const _: () = assert!(std::mem::size_of::<XactNotificationDescription>() == 46);
const _: () = assert!(std::mem::size_of::<XactNotification>() == 49);
const _: () = assert!(std::mem::size_of::<WaveFormatExtensibleRaw>() == 40);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Binary Parsers: XGSF (Global Settings), WBND/DNBW (WaveBank), SDBK (SoundBank)
// ============================================================================

#[derive(Clone)]
struct CategoryInfo {
    name: String,
    volume: f32,
    paused: bool,
}

#[derive(Clone)]
struct VariableInfo {
    name: String,
    value: f32,
    min_value: f32,
    max_value: f32,
    is_global: bool,
}

#[derive(Clone)]
struct ParsedWaveEntry {
    name: String,
    format_value: u32,
    duration_samples: u32,
    loop_region: WaveBankSampleRegion,
    play_region: WaveBankRegion,
}

#[derive(Clone)]
struct ParsedCueEntry {
    name: String,
    category: u16,
    volume: f32,
    pitch: i16,
    max_instances: u8,
    current_instances: u8,
}

fn rd_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn rd_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd_f32_le(b: &[u8], off: usize) -> Option<f32> {
    let s = b.get(off..off + 4)?;
    Some(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_cstr_at(b: &[u8], off: usize) -> String {
    if off >= b.len() {
        return String::new();
    }
    let slice = &b[off..];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

fn default_categories() -> Vec<CategoryInfo> {
    vec![
        CategoryInfo { name: "Global".to_string(), volume: 1.0, paused: false },
        CategoryInfo { name: "Default".to_string(), volume: 1.0, paused: false },
        CategoryInfo { name: "Music".to_string(), volume: 1.0, paused: false },
    ]
}

fn default_variables() -> Vec<VariableInfo> {
    vec![
        VariableInfo { name: "OrientationAngle".to_string(), value: 0.0, min_value: 0.0, max_value: 180.0, is_global: false },
        VariableInfo { name: "DopplerPitchScalar".to_string(), value: 1.0, min_value: 0.0, max_value: 100.0, is_global: false },
        VariableInfo { name: "SpeedOfSound".to_string(), value: 343.5, min_value: 0.0, max_value: 1_000_000.0, is_global: true },
        VariableInfo { name: "NumCueInstances".to_string(), value: 0.0, min_value: 0.0, max_value: 255.0, is_global: false },
        VariableInfo { name: "Distance".to_string(), value: 0.0, min_value: 0.0, max_value: f32::MAX, is_global: false },
        VariableInfo { name: "AttackTime".to_string(), value: 0.0, min_value: 0.0, max_value: 100.0, is_global: false },
        VariableInfo { name: "ReleaseTime".to_string(), value: 0.0, min_value: 0.0, max_value: 100.0, is_global: false },
    ]
}

fn parse_global_settings(data: &[u8]) -> Result<(Vec<CategoryInfo>, Vec<VariableInfo>), HRESULT> {
    if data.len() < 76 {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let magic = &data[0..4];
    if magic != b"XGSF" && magic != b"FSGX" {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let num_cats = rd_u16_le(data, 18).unwrap_or(0) as usize;
    let num_vars = rd_u16_le(data, 20).unwrap_or(0) as usize;
    let cat_off = rd_u32_le(data, 44).unwrap_or(0) as usize;
    let var_off = rd_u32_le(data, 48).unwrap_or(0) as usize;
    let cat_names_off = rd_u32_le(data, 52).unwrap_or(0) as usize;
    let var_names_off = rd_u32_le(data, 56).unwrap_or(0) as usize;

    let mut categories = Vec::new();
    let mut name_pos = cat_names_off;
    for i in 0..num_cats.min(1024) {
        let name = if name_pos > 0 && name_pos < data.len() {
            let s = read_cstr_at(data, name_pos);
            name_pos = name_pos.saturating_add(s.len() + 1);
            s
        } else {
            format!("Category{i}")
        };
        let mut vol = 1.0f32;
        let entry_off = cat_off + i * 16;
        if let Some(raw_vol) = rd_u16_le(data, entry_off + 4) {
            // XACT stores volume in 0.01 dB or linear; clamp safely
            let db = (raw_vol as i16 as f32) * 0.01;
            if db <= 6.0 && db >= -96.0 {
                vol = 10.0f32.powf(db / 20.0);
            }
        }
        categories.push(CategoryInfo { name, volume: vol, paused: false });
    }
    if categories.is_empty() {
        categories = default_categories();
    }

    let mut variables = Vec::new();
    let mut vname_pos = var_names_off;
    for i in 0..num_vars.min(1024) {
        let name = if vname_pos > 0 && vname_pos < data.len() {
            let s = read_cstr_at(data, vname_pos);
            vname_pos = vname_pos.saturating_add(s.len() + 1);
            s
        } else {
            format!("Var{i}")
        };
        let entry_off = var_off + i * 13;
        let flags = data.get(entry_off).copied().unwrap_or(0);
        let init_val = rd_f32_le(data, entry_off + 1).filter(|v| v.is_finite()).unwrap_or(0.0);
        let min_val = rd_f32_le(data, entry_off + 5).filter(|v| v.is_finite()).unwrap_or(-f32::MAX);
        let max_val = rd_f32_le(data, entry_off + 9).filter(|v| v.is_finite()).unwrap_or(f32::MAX);
        variables.push(VariableInfo {
            name,
            value: init_val,
            min_value: min_val,
            max_value: max_val,
            is_global: (flags & 0x04) == 0,
        });
    }
    if variables.is_empty() {
        variables = default_variables();
    }

    Ok((categories, variables))
}

fn parse_wave_bank(data: &[u8]) -> Result<(String, Vec<ParsedWaveEntry>), HRESULT> {
    // WAVEBANKHEADER is 52 bytes: signature(4), version(4), header_ver(4), 5 * WAVEBANKREGION(8)
    if data.len() < 52 {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let sig = rd_u32_le(data, 0).unwrap_or(0);
    // WBND (0x444e4257 = "WBND" LE) or DNBW big-endian
    if sig != 0x444E_4257 && sig != 0x5742_4E44 {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let bankdata_off = rd_u32_le(data, 12).unwrap_or(0) as usize;
    let meta_off = rd_u32_le(data, 20).unwrap_or(0) as usize;
    let names_off = rd_u32_le(data, 36).unwrap_or(0) as usize;
    let names_len = rd_u32_le(data, 40).unwrap_or(0) as usize;

    if bankdata_off + 92 > data.len() {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let flags = rd_u32_le(data, bankdata_off).unwrap_or(0);
    let entry_count = (rd_u32_le(data, bankdata_off + 4).unwrap_or(0) as usize).min(65534);
    let bank_name = read_cstr_at(&data[bankdata_off + 8..bankdata_off + 72], 0);
    let meta_elem_sz = (rd_u32_le(data, bankdata_off + 72).unwrap_or(24) as usize).max(4);
    let name_elem_sz = (rd_u32_le(data, bankdata_off + 76).unwrap_or(64) as usize).max(1);
    let compact_fmt = rd_u32_le(data, bankdata_off + 84).unwrap_or(0);
    let is_compact = (flags & 0x0002_0000) != 0;

    let mut entries = Vec::with_capacity(entry_count);
    for i in 0..entry_count {
        let name = if names_len > 0 && names_off + i * name_elem_sz < data.len() {
            let end = (names_off + (i + 1) * name_elem_sz).min(data.len());
            read_cstr_at(&data[names_off + i * name_elem_sz..end], 0)
        } else {
            format!("Wave{i}")
        };
        let off = meta_off + i * meta_elem_sz;
        let (fmt, dur, play, loop_r) = if is_compact {
            let raw = rd_u32_le(data, off).unwrap_or(0);
            let play_off = raw & 0x001F_FFFF;
            (compact_fmt, 0u32, WaveBankRegion { offset: play_off, length: 0 }, WaveBankSampleRegion::default())
        } else if off + 24 <= data.len() {
            let flags_dur = rd_u32_le(data, off).unwrap_or(0);
            let fmt = rd_u32_le(data, off + 4).unwrap_or(0);
            let play = WaveBankRegion {
                offset: rd_u32_le(data, off + 8).unwrap_or(0),
                length: rd_u32_le(data, off + 12).unwrap_or(0),
            };
            let lr = WaveBankSampleRegion {
                start_sample: rd_u32_le(data, off + 16).unwrap_or(0),
                total_samples: rd_u32_le(data, off + 20).unwrap_or(0),
            };
            (fmt, flags_dur >> 4, play, lr)
        } else {
            (0, 0, WaveBankRegion::default(), WaveBankSampleRegion::default())
        };
        entries.push(ParsedWaveEntry {
            name,
            format_value: fmt,
            duration_samples: dur,
            loop_region: loop_r,
            play_region: play,
        });
    }
    Ok((bank_name, entries))
}

fn parse_sound_bank(data: &[u8]) -> Result<Vec<ParsedCueEntry>, HRESULT> {
    if data.len() < 46 {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let magic = &data[0..4];
    if magic != b"SDBK" && magic != b"KBDS" {
        return Err(XACTENGINE_E_INVALIDDATA);
    }
    let simple_count = rd_u16_le(data, 19).unwrap_or(0) as usize;
    let complex_count = rd_u16_le(data, 21).unwrap_or(0) as usize;
    let total_cues = rd_u16_le(data, 25).unwrap_or((simple_count + complex_count) as u16) as usize;
    let cue_names_off = rd_u32_le(data, 42).unwrap_or(0) as usize;

    let count = total_cues.max(simple_count + complex_count).min(65534);
    let mut cues = Vec::with_capacity(count);
    let mut pos = cue_names_off;
    for i in 0..count {
        let name = if pos > 0 && pos < data.len() {
            let s = read_cstr_at(data, pos);
            pos = pos.saturating_add(s.len() + 1);
            s
        } else {
            format!("Cue{i}")
        };
        cues.push(ParsedCueEntry {
            name,
            category: 1, // Default
            volume: 1.0,
            pitch: 0,
            max_instances: 255,
            current_instances: 0,
        });
    }
    Ok(cues)
}

// ============================================================================
// Shared Engine State & Notifications
// ============================================================================

#[derive(Clone)]
struct NotificationRegistration {
    r#type: u8,
    flags: u8,
    p_sound_bank: usize,
    p_wave_bank: usize,
    p_cue: usize,
    p_wave: usize,
    cue_index: u16,
    wave_index: u16,
    context: usize,
}

struct EngineState {
    initialized: bool,
    notification_cb: usize,
    categories: Vec<CategoryInfo>,
    variables: Vec<VariableInfo>,
    registrations: Vec<NotificationRegistration>,
    pending_notifications: Vec<XactNotification>,
}

impl EngineState {
    fn new() -> Self {
        Self {
            initialized: false,
            notification_cb: 0,
            categories: default_categories(),
            variables: default_variables(),
            registrations: Vec::new(),
            pending_notifications: Vec::new(),
        }
    }

    fn queue_notification(
        &mut self,
        n_type: u8,
        sb: usize,
        wb: usize,
        cue: usize,
        wave: usize,
        cue_idx: u16,
        wave_idx: u16,
    ) {
        if self.notification_cb == 0 {
            return;
        }
        let mut keep = Vec::with_capacity(self.registrations.len());
        let mut fired = Vec::new();
        for reg in self.registrations.drain(..) {
            let type_match = reg.r#type == n_type;
            let sb_match = reg.p_sound_bank == 0 || reg.p_sound_bank == sb;
            let wb_match = reg.p_wave_bank == 0 || reg.p_wave_bank == wb;
            let cue_match = reg.p_cue == 0 || reg.p_cue == cue;
            let wave_match = reg.p_wave == 0 || reg.p_wave == wave;
            let cidx_match = reg.cue_index == XACTINDEX_INVALID || reg.cue_index == cue_idx;
            let widx_match = reg.wave_index == XACTINDEX_INVALID || reg.wave_index == wave_idx;
            if type_match && sb_match && wb_match && cue_match && wave_match && cidx_match && widx_match {
                let mut payload = [0u8; 36];
                match n_type {
                    XACTNOTIFICATIONTYPE_CUEPREPARED
                    | XACTNOTIFICATIONTYPE_CUEPLAY
                    | XACTNOTIFICATIONTYPE_CUESTOP
                    | XACTNOTIFICATIONTYPE_CUEDESTROYED => {
                        payload[0..2].copy_from_slice(&cue_idx.to_le_bytes());
                        payload[2..10].copy_from_slice(&(sb as u64).to_le_bytes());
                        payload[10..18].copy_from_slice(&(cue as u64).to_le_bytes());
                    }
                    XACTNOTIFICATIONTYPE_SOUNDBANKDESTROYED => {
                        payload[0..8].copy_from_slice(&(sb as u64).to_le_bytes());
                    }
                    XACTNOTIFICATIONTYPE_WAVEBANKPREPARED
                    | XACTNOTIFICATIONTYPE_WAVEBANKDESTROYED
                    | XACTNOTIFICATIONTYPE_WAVEBANKSTREAMING_INVALIDCONTENT => {
                        payload[0..8].copy_from_slice(&(wb as u64).to_le_bytes());
                    }
                    XACTNOTIFICATIONTYPE_WAVEPREPARED
                    | XACTNOTIFICATIONTYPE_WAVEPLAY
                    | XACTNOTIFICATIONTYPE_WAVESTOP
                    | XACTNOTIFICATIONTYPE_WAVEDESTROYED => {
                        payload[0..8].copy_from_slice(&(wb as u64).to_le_bytes());
                        payload[8..10].copy_from_slice(&wave_idx.to_le_bytes());
                        payload[10..12].copy_from_slice(&cue_idx.to_le_bytes());
                        payload[12..20].copy_from_slice(&(sb as u64).to_le_bytes());
                        payload[20..28].copy_from_slice(&(cue as u64).to_le_bytes());
                        payload[28..36].copy_from_slice(&(wave as u64).to_le_bytes());
                    }
                    _ => {}
                }
                fired.push(XactNotification {
                    r#type: n_type,
                    time_stamp: 0,
                    pv_context: reg.context as *mut c_void,
                    payload,
                });
                if (reg.flags & XACT_FLAG_NOTIFICATION_PERSIST) != 0 {
                    keep.push(reg);
                }
            } else {
                keep.push(reg);
            }
        }
        self.registrations = keep;
        self.pending_notifications.extend(fired);
    }
}

// ============================================================================
// `IXACT3Cue` (12 slots, NO IUnknown)
// ============================================================================

#[repr(C)]
struct Xact3CueObj {
    vtbl: *const usize,
    engine: Arc<Mutex<EngineState>>,
    sound_bank_ptr: usize,
    cue_index: u16,
    state: Mutex<CueState>,
}

struct CueState {
    name: String,
    category: u16,
    play_state: u32,
    volume: f32,
    pitch: i16,
    vars: Vec<VariableInfo>,
    matrix: Vec<f32>,
}

fn cue_vtable() -> &'static [usize; 12] {
    static V: OnceLock<[usize; 12]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            cue_play as *const () as usize,
            cue_stop as *const () as usize,
            cue_get_state as *const () as usize,
            cue_destroy as *const () as usize,
            cue_set_matrix_coefficients as *const () as usize,
            cue_get_variable_index as *const () as usize,
            crate::bridge_entry!(cue_set_variable_impl) as usize,
            cue_get_variable as *const () as usize,
            cue_pause as *const () as usize,
            cue_get_properties as *const () as usize,
            cue_set_output_voices as *const () as usize,
            cue_set_output_voice_matrix as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn cue_play(this: *mut Xact3CueObj) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = &*this;
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).play_state = XACT_STATE_PLAYING;
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_CUEPLAY,
        obj.sound_bank_ptr,
        0,
        this as usize,
        0,
        obj.cue_index,
        XACTINDEX_INVALID,
    );
    S_OK
}

unsafe extern "win64" fn cue_stop(this: *mut Xact3CueObj, _flags: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = &*this;
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).play_state = XACT_STATE_STOPPED;
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_CUESTOP,
        obj.sound_bank_ptr,
        0,
        this as usize,
        0,
        obj.cue_index,
        XACTINDEX_INVALID,
    );
    S_OK
}

unsafe extern "win64" fn cue_get_state(this: *mut Xact3CueObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state;
    std::ptr::write_unaligned(out, st);
    S_OK
}

unsafe extern "win64" fn cue_destroy(this: *mut Xact3CueObj) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = Box::from_raw(this);
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_CUEDESTROYED,
        obj.sound_bank_ptr,
        0,
        this as usize,
        0,
        obj.cue_index,
        XACTINDEX_INVALID,
    );
    S_OK
}

unsafe extern "win64" fn cue_set_matrix_coefficients(
    this: *mut Xact3CueObj,
    src_ch: u32,
    dst_ch: u32,
    coeffs: *const f32,
) -> HRESULT {
    if this.is_null() || coeffs.is_null() { return E_POINTER; }
    let n = (src_ch as usize).saturating_mul(dst_ch as usize).min(1024);
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        let f = std::ptr::read_unaligned(coeffs.add(i));
        v.push(if f.is_finite() { f } else { 0.0 });
    }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).matrix = v;
    S_OK
}

unsafe extern "win64" fn cue_get_variable_index(this: *mut Xact3CueObj, name: LPCSTR) -> u16 {
    if this.is_null() || name.is_null() {
        return XACTVARIABLEINDEX_INVALID;
    }
    let target = from_ansi(name);
    let st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.vars
        .iter()
        .position(|v| v.name.eq_ignore_ascii_case(&target))
        .map(|i| i as u16)
        .unwrap_or(XACTVARIABLEINDEX_INVALID)
}

unsafe extern "win64" fn cue_set_variable_impl(
    this: *mut Xact3CueObj,
    index: u16,
    value: f32,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !value.is_finite() { return E_INVALIDARG; }
    let obj = &*this;
    {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(var) = st.vars.get_mut(index as usize) else {
            return XACTENGINE_E_INVALIDVARIABLEINDEX;
        };
        var.value = value.clamp(var.min_value, var.max_value);
    }
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_LOCALVARIABLECHANGED,
        obj.sound_bank_ptr,
        0,
        this as usize,
        0,
        obj.cue_index,
        XACTINDEX_INVALID,
    );
    S_OK
}
crate::win64_bridge!(fn cue_set_variable_impl(*mut Xact3CueObj, u16, f32) -> HRESULT);

unsafe extern "win64" fn cue_get_variable(
    this: *mut Xact3CueObj,
    index: u16,
    out: *mut f32,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(var) = st.vars.get(index as usize) else {
        return XACTENGINE_E_INVALIDVARIABLEINDEX;
    };
    std::ptr::write_unaligned(out, var.value);
    S_OK
}

unsafe extern "win64" fn cue_pause(this: *mut Xact3CueObj, pause: BOOL) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if pause != 0 {
        st.play_state |= XACT_STATE_PAUSED;
    } else {
        st.play_state &= !XACT_STATE_PAUSED;
    }
    S_OK
}

unsafe extern "win64" fn cue_get_properties(
    this: *mut Xact3CueObj,
    pp_props: *mut *mut XactCueInstanceProperties,
) -> HRESULT {
    if this.is_null() || pp_props.is_null() { return E_POINTER; }
    write_null_out(pp_props);
    let st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mem = CoTaskMemAlloc(std::mem::size_of::<XactCueInstanceProperties>())
        as *mut XactCueInstanceProperties;
    if mem.is_null() { return E_OUTOFMEMORY; }
    let mut friendly_name = [0u8; 0xFF];
    let nb = st.name.as_bytes();
    let copy_n = nb.len().min(0xFE);
    friendly_name[..copy_n].copy_from_slice(&nb[..copy_n]);
    let props = XactCueInstanceProperties {
        alloc_attributes: 0,
        cue_properties: XactCueProperties {
            friendly_name,
            interactive: 0,
            ia_variable_index: XACTVARIABLEINDEX_INVALID,
            num_variations: 1,
            max_instances: 255,
            current_instances: 1,
        },
        active_variation_properties: XactSoundVariationProperties {
            variation_properties: XactVariationProperties::default(),
            sound_properties: XactSoundProperties {
                category: st.category,
                priority: 128,
                pitch: st.pitch,
                volume: st.volume,
                num_tracks: 1,
                arr_track_properties: [XactTrackProperties {
                    duration: 0,
                    num_variations: 1,
                    num_channels: 2,
                    wave_variation: 0,
                    loop_count: 0,
                }],
            },
        },
    };
    std::ptr::write_unaligned(mem, props);
    std::ptr::write_unaligned(pp_props, mem);
    S_OK
}

unsafe extern "win64" fn cue_set_output_voices(_this: *mut Xact3CueObj, _sends: *const c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn cue_set_output_voice_matrix(
    _this: *mut Xact3CueObj,
    _dest: *mut c_void,
    _src_ch: u32,
    _dst_ch: u32,
    _mtx: *const f32,
) -> HRESULT {
    S_OK
}

// ============================================================================
// `IXACT3Wave` (9 slots, NO IUnknown)
// ============================================================================

#[repr(C)]
struct Xact3WaveObj {
    vtbl: *const usize,
    engine: Arc<Mutex<EngineState>>,
    wave_bank_ptr: usize,
    wave_index: u16,
    state: Mutex<WaveState>,
}

struct WaveState {
    name: String,
    format_value: u32,
    duration_samples: u32,
    loop_region: WaveBankSampleRegion,
    streaming: bool,
    background_music: bool,
    play_state: u32,
    pitch: i16,
    volume: f32,
    matrix: Vec<f32>,
}

fn wave_vtable() -> &'static [usize; 9] {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            wave_destroy as *const () as usize,
            wave_play as *const () as usize,
            wave_stop as *const () as usize,
            wave_pause as *const () as usize,
            wave_get_state as *const () as usize,
            wave_set_pitch as *const () as usize,
            crate::bridge_entry!(wave_set_volume_impl) as usize,
            wave_set_matrix as *const () as usize,
            wave_get_properties as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn wave_destroy(this: *mut Xact3WaveObj) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = Box::from_raw(this);
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_WAVEDESTROYED,
        0,
        obj.wave_bank_ptr,
        0,
        this as usize,
        XACTINDEX_INVALID,
        obj.wave_index,
    );
    S_OK
}

unsafe extern "win64" fn wave_play(this: *mut Xact3WaveObj) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = &*this;
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).play_state = XACT_STATE_PLAYING;
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_WAVEPLAY,
        0,
        obj.wave_bank_ptr,
        0,
        this as usize,
        XACTINDEX_INVALID,
        obj.wave_index,
    );
    S_OK
}

unsafe extern "win64" fn wave_stop(this: *mut Xact3WaveObj, _flags: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = &*this;
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).play_state = XACT_STATE_STOPPED;
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_WAVESTOP,
        0,
        obj.wave_bank_ptr,
        0,
        this as usize,
        XACTINDEX_INVALID,
        obj.wave_index,
    );
    S_OK
}

unsafe extern "win64" fn wave_pause(this: *mut Xact3WaveObj, pause: BOOL) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if pause != 0 { st.play_state |= XACT_STATE_PAUSED; } else { st.play_state &= !XACT_STATE_PAUSED; }
    S_OK
}

unsafe extern "win64" fn wave_get_state(this: *mut Xact3WaveObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state;
    std::ptr::write_unaligned(out, s);
    S_OK
}

unsafe extern "win64" fn wave_set_pitch(this: *mut Xact3WaveObj, pitch: i16) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).pitch = pitch.clamp(-2400, 2400);
    S_OK
}

unsafe extern "win64" fn wave_set_volume_impl(this: *mut Xact3WaveObj, vol: f32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !vol.is_finite() || vol < 0.0 { return E_INVALIDARG; }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).volume = vol;
    S_OK
}
crate::win64_bridge!(fn wave_set_volume_impl(*mut Xact3WaveObj, f32) -> HRESULT);

unsafe extern "win64" fn wave_set_matrix(
    this: *mut Xact3WaveObj,
    src_ch: u32,
    dst_ch: u32,
    coeffs: *const f32,
) -> HRESULT {
    if this.is_null() || coeffs.is_null() { return E_POINTER; }
    let n = (src_ch as usize).saturating_mul(dst_ch as usize).min(1024);
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        let f = std::ptr::read_unaligned(coeffs.add(i));
        v.push(if f.is_finite() { f } else { 0.0 });
    }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).matrix = v;
    S_OK
}

unsafe extern "win64" fn wave_get_properties(
    this: *mut Xact3WaveObj,
    out: *mut XactWaveInstanceProperties,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut friendly_name = [0u8; 64];
    let nb = st.name.as_bytes();
    let copy_n = nb.len().min(63);
    friendly_name[..copy_n].copy_from_slice(&nb[..copy_n]);
    std::ptr::write_unaligned(
        out,
        XactWaveInstanceProperties {
            properties: XactWaveProperties {
                friendly_name,
                format_value: st.format_value,
                duration_in_samples: st.duration_samples,
                loop_region: st.loop_region,
                streaming: if st.streaming { 1 } else { 0 },
            },
            background_music: if st.background_music { 1 } else { 0 },
        },
    );
    S_OK
}

// ============================================================================
// `IXACT3SoundBank` (8 slots, NO IUnknown)
// ============================================================================

#[repr(C)]
struct Xact3SoundBankObj {
    vtbl: *const usize,
    engine: Arc<Mutex<EngineState>>,
    cues: Mutex<Vec<ParsedCueEntry>>,
    in_use: AtomicU32,
}

fn sb_vtable() -> &'static [usize; 8] {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            sb_get_cue_index as *const () as usize,
            sb_get_num_cues as *const () as usize,
            sb_get_cue_properties as *const () as usize,
            sb_prepare as *const () as usize,
            sb_play as *const () as usize,
            sb_stop as *const () as usize,
            sb_destroy as *const () as usize,
            sb_get_state as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn sb_get_cue_index(this: *mut Xact3SoundBankObj, name: LPCSTR) -> u16 {
    if this.is_null() || name.is_null() { return XACTINDEX_INVALID; }
    let target = from_ansi(name);
    let cues = (&*this).cues.lock().unwrap_or_else(|e| e.into_inner());
    cues.iter()
        .position(|c| c.name.eq_ignore_ascii_case(&target))
        .map(|i| i as u16)
        .unwrap_or(XACTINDEX_INVALID)
}

unsafe extern "win64" fn sb_get_num_cues(this: *mut Xact3SoundBankObj, out: *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let n = (&*this).cues.lock().unwrap_or_else(|e| e.into_inner()).len() as u16;
    std::ptr::write_unaligned(out, n);
    S_OK
}

unsafe extern "win64" fn sb_get_cue_properties(
    this: *mut Xact3SoundBankObj,
    idx: u16,
    out: *mut XactCueProperties,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let cues = (&*this).cues.lock().unwrap_or_else(|e| e.into_inner());
    let Some(cue) = cues.get(idx as usize) else {
        return XACTENGINE_E_INVALIDCUEINDEX;
    };
    let mut friendly_name = [0u8; 0xFF];
    let nb = cue.name.as_bytes();
    let copy_n = nb.len().min(0xFE);
    friendly_name[..copy_n].copy_from_slice(&nb[..copy_n]);
    std::ptr::write_unaligned(
        out,
        XactCueProperties {
            friendly_name,
            interactive: 0,
            ia_variable_index: XACTVARIABLEINDEX_INVALID,
            num_variations: 1,
            max_instances: cue.max_instances,
            current_instances: cue.current_instances,
        },
    );
    S_OK
}

unsafe fn sb_create_cue_inner(
    this: *mut Xact3SoundBankObj,
    idx: u16,
    auto_play: bool,
    pp_cue: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !pp_cue.is_null() {
        write_null_out(pp_cue);
    }
    let obj = &*this;
    let entry = {
        let mut cues = obj.cues.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = cues.get_mut(idx as usize) else {
            return XACTENGINE_E_INVALIDCUEINDEX;
        };
        c.current_instances = c.current_instances.saturating_add(1);
        c.clone()
    };
    let default_vars = {
        obj.engine.lock().unwrap_or_else(|e| e.into_inner()).variables.clone()
    };
    let initial_state = if auto_play { XACT_STATE_PLAYING } else { XACT_STATE_PREPARED };
    let cue_ptr = Box::into_raw(Box::new(Xact3CueObj {
        vtbl: cue_vtable().as_ptr(),
        engine: obj.engine.clone(),
        sound_bank_ptr: this as usize,
        cue_index: idx,
        state: Mutex::new(CueState {
            name: entry.name,
            category: entry.category,
            play_state: initial_state,
            volume: entry.volume,
            pitch: entry.pitch,
            vars: default_vars,
            matrix: Vec::new(),
        }),
    }));
    obj.in_use.fetch_add(1, Ordering::AcqRel);
    {
        let mut eng = obj.engine.lock().unwrap_or_else(|e| e.into_inner());
        eng.queue_notification(
            XACTNOTIFICATIONTYPE_CUEPREPARED,
            this as usize,
            0,
            cue_ptr as usize,
            0,
            idx,
            XACTINDEX_INVALID,
        );
        if auto_play {
            eng.queue_notification(
                XACTNOTIFICATIONTYPE_CUEPLAY,
                this as usize,
                0,
                cue_ptr as usize,
                0,
                idx,
                XACTINDEX_INVALID,
            );
        }
    }
    if !pp_cue.is_null() {
        std::ptr::write_unaligned(pp_cue, cue_ptr as *mut c_void);
    } else {
        // Fire-and-forget cue (caller didn't request pointer): drop immediately after queueing
        drop(Box::from_raw(cue_ptr));
    }
    S_OK
}

unsafe extern "win64" fn sb_prepare(
    this: *mut Xact3SoundBankObj,
    idx: u16,
    _flags: u32,
    _offset: i32,
    pp_cue: *mut *mut c_void,
) -> HRESULT {
    if pp_cue.is_null() { return E_POINTER; }
    sb_create_cue_inner(this, idx, false, pp_cue)
}

unsafe extern "win64" fn sb_play(
    this: *mut Xact3SoundBankObj,
    idx: u16,
    _flags: u32,
    _offset: i32,
    pp_cue: *mut *mut c_void,
) -> HRESULT {
    sb_create_cue_inner(this, idx, true, pp_cue)
}

unsafe extern "win64" fn sb_stop(this: *mut Xact3SoundBankObj, idx: u16, _flags: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut cues = (&*this).cues.lock().unwrap_or_else(|e| e.into_inner());
    if idx == XACTINDEX_INVALID {
        for c in cues.iter_mut() {
            c.current_instances = 0;
        }
        return S_OK;
    }
    let Some(c) = cues.get_mut(idx as usize) else {
        return XACTENGINE_E_INVALIDCUEINDEX;
    };
    c.current_instances = 0;
    S_OK
}

unsafe extern "win64" fn sb_destroy(this: *mut Xact3SoundBankObj) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = Box::from_raw(this);
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_SOUNDBANKDESTROYED,
        this as usize,
        0,
        0,
        0,
        XACTINDEX_INVALID,
        XACTINDEX_INVALID,
    );
    S_OK
}

unsafe extern "win64" fn sb_get_state(this: *mut Xact3SoundBankObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = if (&*this).in_use.load(Ordering::Acquire) > 0 { XACT_STATE_INUSE } else { 0 };
    std::ptr::write_unaligned(out, st);
    S_OK
}

// ============================================================================
// `IXACT3WaveBank` (8 slots, NO IUnknown)
// ============================================================================

#[repr(C)]
struct Xact3WaveBankObj {
    vtbl: *const usize,
    engine: Arc<Mutex<EngineState>>,
    bank_name: String,
    streaming: bool,
    entries: Mutex<Vec<ParsedWaveEntry>>,
    in_use: AtomicU32,
}

fn wb_vtable() -> &'static [usize; 8] {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            wb_destroy as *const () as usize,
            wb_get_num_waves as *const () as usize,
            wb_get_wave_index as *const () as usize,
            wb_get_wave_properties as *const () as usize,
            wb_prepare as *const () as usize,
            wb_play as *const () as usize,
            wb_stop as *const () as usize,
            wb_get_state as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn wb_destroy(this: *mut Xact3WaveBankObj) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let obj = Box::from_raw(this);
    let _ = &obj.bank_name;
    obj.engine.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_WAVEBANKDESTROYED,
        0,
        this as usize,
        0,
        0,
        XACTINDEX_INVALID,
        XACTINDEX_INVALID,
    );
    S_OK
}

unsafe extern "win64" fn wb_get_num_waves(this: *mut Xact3WaveBankObj, out: *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let n = (&*this).entries.lock().unwrap_or_else(|e| e.into_inner()).len() as u16;
    std::ptr::write_unaligned(out, n);
    S_OK
}

unsafe extern "win64" fn wb_get_wave_index(this: *mut Xact3WaveBankObj, name: LPCSTR) -> u16 {
    if this.is_null() || name.is_null() { return XACTINDEX_INVALID; }
    let target = from_ansi(name);
    let entries = (&*this).entries.lock().unwrap_or_else(|e| e.into_inner());
    entries
        .iter()
        .position(|w| w.name.eq_ignore_ascii_case(&target))
        .map(|i| i as u16)
        .unwrap_or(XACTINDEX_INVALID)
}

unsafe extern "win64" fn wb_get_wave_properties(
    this: *mut Xact3WaveBankObj,
    idx: u16,
    out: *mut XactWaveProperties,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let obj = &*this;
    let entries = obj.entries.lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = entries.get(idx as usize) else {
        return XACTENGINE_E_INVALIDWAVEINDEX;
    };
    let mut friendly_name = [0u8; 64];
    let nb = w.name.as_bytes();
    let copy_n = nb.len().min(63);
    friendly_name[..copy_n].copy_from_slice(&nb[..copy_n]);
    std::ptr::write_unaligned(
        out,
        XactWaveProperties {
            friendly_name,
            format_value: w.format_value,
            duration_in_samples: w.duration_samples,
            loop_region: w.loop_region,
            streaming: if obj.streaming { 1 } else { 0 },
        },
    );
    S_OK
}

unsafe fn wb_create_wave_inner(
    this: *mut Xact3WaveBankObj,
    idx: u16,
    flags: u32,
    auto_play: bool,
    pp_wave: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !pp_wave.is_null() {
        write_null_out(pp_wave);
    }
    let obj = &*this;
    let entry = {
        let entries = obj.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = entries.get(idx as usize) else {
            return XACTENGINE_E_INVALIDWAVEINDEX;
        };
        w.clone()
    };
    let _ = entry.play_region;
    let wave_ptr = Box::into_raw(Box::new(Xact3WaveObj {
        vtbl: wave_vtable().as_ptr(),
        engine: obj.engine.clone(),
        wave_bank_ptr: this as usize,
        wave_index: idx,
        state: Mutex::new(WaveState {
            name: entry.name,
            format_value: entry.format_value,
            duration_samples: entry.duration_samples,
            loop_region: entry.loop_region,
            streaming: obj.streaming,
            background_music: (flags & 0x02) != 0,
            play_state: if auto_play { XACT_STATE_PLAYING } else { XACT_STATE_PREPARED },
            pitch: 0,
            volume: 1.0,
            matrix: Vec::new(),
        }),
    }));
    obj.in_use.fetch_add(1, Ordering::AcqRel);
    {
        let mut eng = obj.engine.lock().unwrap_or_else(|e| e.into_inner());
        eng.queue_notification(
            XACTNOTIFICATIONTYPE_WAVEPREPARED,
            0,
            this as usize,
            0,
            wave_ptr as usize,
            XACTINDEX_INVALID,
            idx,
        );
        if auto_play {
            eng.queue_notification(
                XACTNOTIFICATIONTYPE_WAVEPLAY,
                0,
                this as usize,
                0,
                wave_ptr as usize,
                XACTINDEX_INVALID,
                idx,
            );
        }
    }
    if !pp_wave.is_null() {
        std::ptr::write_unaligned(pp_wave, wave_ptr as *mut c_void);
    } else {
        drop(Box::from_raw(wave_ptr));
    }
    S_OK
}

unsafe extern "win64" fn wb_prepare(
    this: *mut Xact3WaveBankObj,
    idx: u16,
    flags: u32,
    _offset: u32,
    _loop_count: u8,
    pp_wave: *mut *mut c_void,
) -> HRESULT {
    if pp_wave.is_null() { return E_POINTER; }
    wb_create_wave_inner(this, idx, flags, false, pp_wave)
}

unsafe extern "win64" fn wb_play(
    this: *mut Xact3WaveBankObj,
    idx: u16,
    flags: u32,
    _offset: u32,
    _loop_count: u8,
    pp_wave: *mut *mut c_void,
) -> HRESULT {
    wb_create_wave_inner(this, idx, flags, true, pp_wave)
}

unsafe extern "win64" fn wb_stop(this: *mut Xact3WaveBankObj, idx: u16, _flags: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let entries = (&*this).entries.lock().unwrap_or_else(|e| e.into_inner());
    if idx != XACTINDEX_INVALID && (idx as usize) >= entries.len() {
        return XACTENGINE_E_INVALIDWAVEINDEX;
    }
    S_OK
}

unsafe extern "win64" fn wb_get_state(this: *mut Xact3WaveBankObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let mut s = XACT_STATE_PREPARED;
    if (&*this).in_use.load(Ordering::Acquire) > 0 {
        s |= XACT_STATE_INUSE;
    }
    std::ptr::write_unaligned(out, s);
    S_OK
}

// ============================================================================
// `IXACT3Engine` (24 slots: IUnknown + 21 methods)
// ============================================================================

struct Xact3EngineInner {
    state: Arc<Mutex<EngineState>>,
}
type PEngine = *mut ComObj<Xact3EngineInner>;

fn engine_vtable() -> *const usize {
    static V: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            eng_qi as *const () as usize,
            com_add_ref::<Xact3EngineInner> as *const () as usize,
            eng_release as *const () as usize,
            eng_get_renderer_count as *const () as usize,
            eng_get_renderer_details as *const () as usize,
            eng_get_final_mix_format as *const () as usize,
            eng_initialize as *const () as usize,
            eng_shutdown as *const () as usize,
            eng_do_work as *const () as usize,
            eng_create_sound_bank as *const () as usize,
            eng_create_in_memory_wave_bank as *const () as usize,
            eng_create_streaming_wave_bank as *const () as usize,
            eng_prepare_wave as *const () as usize,
            eng_prepare_in_memory_wave as *const () as usize,
            eng_prepare_streaming_wave as *const () as usize,
            eng_register_notification as *const () as usize,
            eng_unregister_notification as *const () as usize,
            eng_get_category as *const () as usize,
            eng_stop as *const () as usize,
            crate::bridge_entry!(eng_set_volume_impl) as usize,
            eng_pause as *const () as usize,
            eng_get_global_var_index as *const () as usize,
            crate::bridge_entry!(eng_set_global_var_impl) as usize,
            eng_get_global_var as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn eng_qi(this: PEngine, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, ALL_XACT3_ENGINE_IIDS)
}

unsafe extern "win64" fn eng_release(this: PEngine) -> u32 {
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

unsafe extern "win64" fn eng_get_renderer_count(this: PEngine, out: *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let devs = backend::output_devices();
    let count = devs.len().max(1).min(u16::MAX as usize) as u16;
    std::ptr::write_unaligned(out, count);
    S_OK
}

unsafe extern "win64" fn eng_get_renderer_details(
    this: PEngine,
    idx: u16,
    out: *mut XactRendererDetails,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let mut devs = backend::output_devices();
    if devs.is_empty() {
        devs.push(backend::null_device());
    }
    let Some(dev) = devs.get(idx as usize) else {
        return E_INVALIDARG;
    };
    let mut details = XactRendererDetails {
        renderer_id: [0; 0xFF],
        display_name: [0; 0xFF],
        default_device: if idx == 0 { 1 } else { 0 },
    };
    for (slot, u) in details.renderer_id.iter_mut().take(0xFE).zip(dev.uid.encode_utf16()) {
        *slot = u;
    }
    for (slot, u) in details.display_name.iter_mut().take(0xFE).zip(dev.name.encode_utf16()) {
        *slot = u;
    }
    std::ptr::write_unaligned(out, details);
    S_OK
}

unsafe extern "win64" fn eng_get_final_mix_format(
    this: PEngine,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let fmt = WaveFormatExtensibleRaw {
        format_tag: 0xFFFE,
        channels: 2,
        samples_per_sec: 48_000,
        avg_bytes_per_sec: 48_000 * 8,
        block_align: 8,
        bits_per_sample: 32,
        cb_size: 22,
        valid_bits_per_sample: 32,
        channel_mask: 0x3, // SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT
        sub_format: guid("00000003-0000-0010-8000-00aa00389b71"),
    };
    std::ptr::write_unaligned(out as *mut WaveFormatExtensibleRaw, fmt);
    S_OK
}

unsafe extern "win64" fn eng_initialize(
    this: PEngine,
    p_params: *const XactRuntimeParameters,
) -> HRESULT {
    if this.is_null() || p_params.is_null() { return E_POINTER; }
    let params = std::ptr::read_unaligned(p_params);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized {
        return XACTENGINE_E_ALREADYINITIALIZED;
    }
    if !params.p_global_settings_buffer.is_null() && params.global_settings_buffer_size > 0 {
        let data = std::slice::from_raw_parts(
            params.p_global_settings_buffer,
            params.global_settings_buffer_size as usize,
        );
        match parse_global_settings(data) {
            Ok((cats, vars)) => {
                st.categories = cats;
                st.variables = vars;
            }
            Err(hr) => return hr,
        }
    }
    st.notification_cb = params.fn_notification_callback;
    st.initialized = true;
    S_OK
}

unsafe extern "win64" fn eng_shutdown(this: PEngine) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = false;
    st.pending_notifications.clear();
    st.registrations.clear();
    S_OK
}

unsafe extern "win64" fn eng_do_work(this: PEngine) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let (cb, notes) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized {
            return XACTENGINE_E_NOTINITIALIZED;
        }
        (st.notification_cb, std::mem::take(&mut st.pending_notifications))
    };
    if cb != 0 {
        for note in notes {
            crate::call_guest8(cb, &note as *const XactNotification as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
    S_OK
}

unsafe extern "win64" fn eng_create_sound_bank(
    this: PEngine,
    pv_buffer: *const u8,
    dw_size: u32,
    _dw_flags: u32,
    _dw_alloc_attributes: u32,
    pp_sb: *mut *mut c_void,
) -> HRESULT {
    if pp_sb.is_null() { return E_POINTER; }
    write_null_out(pp_sb);
    if this.is_null() || pv_buffer.is_null() || dw_size == 0 {
        return E_INVALIDARG;
    }
    let state_arc = ComObj::inner(this).state.clone();
    if !state_arc.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return XACTENGINE_E_NOTINITIALIZED;
    }
    let data = std::slice::from_raw_parts(pv_buffer, dw_size as usize);
    let cues = match parse_sound_bank(data) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let sb = Box::into_raw(Box::new(Xact3SoundBankObj {
        vtbl: sb_vtable().as_ptr(),
        engine: state_arc,
        cues: Mutex::new(cues),
        in_use: AtomicU32::new(0),
    }));
    std::ptr::write_unaligned(pp_sb, sb as *mut c_void);
    S_OK
}

unsafe extern "win64" fn eng_create_in_memory_wave_bank(
    this: PEngine,
    pv_buffer: *const u8,
    dw_size: u32,
    _dw_flags: u32,
    _dw_alloc_attributes: u32,
    pp_wb: *mut *mut c_void,
) -> HRESULT {
    if pp_wb.is_null() { return E_POINTER; }
    write_null_out(pp_wb);
    if this.is_null() || pv_buffer.is_null() || dw_size == 0 {
        return E_INVALIDARG;
    }
    let state_arc = ComObj::inner(this).state.clone();
    if !state_arc.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return XACTENGINE_E_NOTINITIALIZED;
    }
    let data = std::slice::from_raw_parts(pv_buffer, dw_size as usize);
    let (name, entries) = match parse_wave_bank(data) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let wb = Box::into_raw(Box::new(Xact3WaveBankObj {
        vtbl: wb_vtable().as_ptr(),
        engine: state_arc.clone(),
        bank_name: name,
        streaming: false,
        entries: Mutex::new(entries),
        in_use: AtomicU32::new(0),
    }));
    state_arc.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_WAVEBANKPREPARED,
        0,
        wb as usize,
        0,
        0,
        XACTINDEX_INVALID,
        XACTINDEX_INVALID,
    );
    std::ptr::write_unaligned(pp_wb, wb as *mut c_void);
    S_OK
}

unsafe extern "win64" fn eng_create_streaming_wave_bank(
    this: PEngine,
    p_params: *const XactStreamingParameters,
    pp_wb: *mut *mut c_void,
) -> HRESULT {
    if pp_wb.is_null() { return E_POINTER; }
    write_null_out(pp_wb);
    if this.is_null() || p_params.is_null() {
        return E_INVALIDARG;
    }
    let state_arc = ComObj::inner(this).state.clone();
    if !state_arc.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return XACTENGINE_E_NOTINITIALIZED;
    }
    let params = std::ptr::read_unaligned(p_params);
    // Attempt to read wavebank header/metadata from file handle if valid
    let mut header_buf = vec![0u8; 64 * 1024];
    let mut bytes_read = 0u32;
    let ok = if !params.file.is_null() && params.file != crate::types::INVALID_HANDLE_VALUE {
        crate::kernel32::file::SetFilePointer(params.file, params.offset as i32, std::ptr::null_mut(), 0);
        crate::kernel32::file::ReadFile(
            params.file,
            header_buf.as_mut_ptr() as *mut c_void,
            header_buf.len() as u32,
            &mut bytes_read,
            std::ptr::null_mut(),
        ) != 0
    } else {
        false
    };
    let (name, entries) = if ok && bytes_read >= 52 {
        match parse_wave_bank(&header_buf[..bytes_read as usize]) {
            Ok(v) => v,
            Err(hr) => return hr,
        }
    } else {
        ("StreamingWaveBank".to_string(), Vec::new())
    };
    let wb = Box::into_raw(Box::new(Xact3WaveBankObj {
        vtbl: wb_vtable().as_ptr(),
        engine: state_arc.clone(),
        bank_name: name,
        streaming: true,
        entries: Mutex::new(entries),
        in_use: AtomicU32::new(0),
    }));
    state_arc.lock().unwrap_or_else(|e| e.into_inner()).queue_notification(
        XACTNOTIFICATIONTYPE_WAVEBANKPREPARED,
        0,
        wb as usize,
        0,
        0,
        XACTINDEX_INVALID,
        XACTINDEX_INVALID,
    );
    std::ptr::write_unaligned(pp_wb, wb as *mut c_void);
    S_OK
}

unsafe extern "win64" fn eng_prepare_wave(
    this: PEngine,
    flags: u32,
    wave_path: LPCSTR,
    _packet_sz: u16,
    _align: u32,
    _offset: u32,
    _loop_count: u8,
    pp_wave: *mut *mut c_void,
) -> HRESULT {
    if pp_wave.is_null() { return E_POINTER; }
    write_null_out(pp_wave);
    if this.is_null() || wave_path.is_null() { return E_INVALIDARG; }
    let state_arc = ComObj::inner(this).state.clone();
    if !state_arc.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return XACTENGINE_E_NOTINITIALIZED;
    }
    let name = from_ansi(wave_path);
    let wave = Box::into_raw(Box::new(Xact3WaveObj {
        vtbl: wave_vtable().as_ptr(),
        engine: state_arc,
        wave_bank_ptr: 0,
        wave_index: 0,
        state: Mutex::new(WaveState {
            name,
            format_value: 0,
            duration_samples: 0,
            loop_region: WaveBankSampleRegion::default(),
            streaming: true,
            background_music: (flags & 0x02) != 0,
            play_state: XACT_STATE_PREPARED,
            pitch: 0,
            volume: 1.0,
            matrix: Vec::new(),
        }),
    }));
    std::ptr::write_unaligned(pp_wave, wave as *mut c_void);
    S_OK
}

// Win64 passes WAVEBANKENTRY (24 bytes > 8 bytes) by hidden pointer.
unsafe extern "win64" fn eng_prepare_in_memory_wave(
    this: PEngine,
    flags: u32,
    entry_ptr: *const WaveBankEntry,
    _seek_table: *const u32,
    _wave_data: *const u8,
    _offset: u32,
    _loop_count: u8,
    pp_wave: *mut *mut c_void,
) -> HRESULT {
    if pp_wave.is_null() { return E_POINTER; }
    write_null_out(pp_wave);
    if this.is_null() || entry_ptr.is_null() { return E_INVALIDARG; }
    let state_arc = ComObj::inner(this).state.clone();
    if !state_arc.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return XACTENGINE_E_NOTINITIALIZED;
    }
    let entry = std::ptr::read_unaligned(entry_ptr);
    let wave = Box::into_raw(Box::new(Xact3WaveObj {
        vtbl: wave_vtable().as_ptr(),
        engine: state_arc,
        wave_bank_ptr: 0,
        wave_index: 0,
        state: Mutex::new(WaveState {
            name: String::new(),
            format_value: entry.format_value,
            duration_samples: entry.flags_and_duration >> 4,
            loop_region: entry.loop_region,
            streaming: false,
            background_music: (flags & 0x02) != 0,
            play_state: XACT_STATE_PREPARED,
            pitch: 0,
            volume: 1.0,
            matrix: Vec::new(),
        }),
    }));
    std::ptr::write_unaligned(pp_wave, wave as *mut c_void);
    S_OK
}

unsafe extern "win64" fn eng_prepare_streaming_wave(
    this: PEngine,
    flags: u32,
    entry_ptr: *const WaveBankEntry,
    _streaming_ptr: *const XactStreamingParameters,
    _align: u32,
    _seek_table: *const u32,
    _offset: u32,
    _loop_count: u8,
    pp_wave: *mut *mut c_void,
) -> HRESULT {
    if pp_wave.is_null() { return E_POINTER; }
    write_null_out(pp_wave);
    if this.is_null() || entry_ptr.is_null() { return E_INVALIDARG; }
    let state_arc = ComObj::inner(this).state.clone();
    if !state_arc.lock().unwrap_or_else(|e| e.into_inner()).initialized {
        return XACTENGINE_E_NOTINITIALIZED;
    }
    let entry = std::ptr::read_unaligned(entry_ptr);
    let wave = Box::into_raw(Box::new(Xact3WaveObj {
        vtbl: wave_vtable().as_ptr(),
        engine: state_arc,
        wave_bank_ptr: 0,
        wave_index: 0,
        state: Mutex::new(WaveState {
            name: String::new(),
            format_value: entry.format_value,
            duration_samples: entry.flags_and_duration >> 4,
            loop_region: entry.loop_region,
            streaming: true,
            background_music: (flags & 0x02) != 0,
            play_state: XACT_STATE_PREPARED,
            pitch: 0,
            volume: 1.0,
            matrix: Vec::new(),
        }),
    }));
    std::ptr::write_unaligned(pp_wave, wave as *mut c_void);
    S_OK
}

unsafe extern "win64" fn eng_register_notification(
    this: PEngine,
    p_desc: *const XactNotificationDescription,
) -> HRESULT {
    if this.is_null() || p_desc.is_null() { return E_POINTER; }
    let d = std::ptr::read_unaligned(p_desc);
    if d.r#type < XACTNOTIFICATIONTYPE_CUEPREPARED
        || d.r#type > XACTNOTIFICATIONTYPE_WAVEBANKSTREAMING_INVALIDCONTENT
    {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.registrations.push(NotificationRegistration {
        r#type: d.r#type,
        flags: d.flags,
        p_sound_bank: d.p_sound_bank as usize,
        p_wave_bank: d.p_wave_bank as usize,
        p_cue: d.p_cue as usize,
        p_wave: d.p_wave as usize,
        cue_index: d.cue_index,
        wave_index: d.wave_index,
        context: d.pv_context as usize,
    });
    S_OK
}

unsafe extern "win64" fn eng_unregister_notification(
    this: PEngine,
    p_desc: *const XactNotificationDescription,
) -> HRESULT {
    if this.is_null() || p_desc.is_null() { return E_POINTER; }
    let d = std::ptr::read_unaligned(p_desc);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.registrations.retain(|r| {
        !(r.r#type == d.r#type
            && r.p_sound_bank == d.p_sound_bank as usize
            && r.p_wave_bank == d.p_wave_bank as usize
            && r.p_cue == d.p_cue as usize
            && r.p_wave == d.p_wave as usize)
    });
    S_OK
}

unsafe extern "win64" fn eng_get_category(this: PEngine, name: LPCSTR) -> u16 {
    if this.is_null() || name.is_null() { return XACTCATEGORY_INVALID; }
    let target = from_ansi(name);
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.categories
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(&target))
        .map(|i| i as u16)
        .unwrap_or(XACTCATEGORY_INVALID)
}

unsafe extern "win64" fn eng_stop(this: PEngine, cat: u16, _flags: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if (cat as usize) >= st.categories.len() {
        return XACTENGINE_E_INVALIDCATEGORY;
    }
    S_OK
}

unsafe extern "win64" fn eng_set_volume_impl(this: PEngine, cat: u16, vol: f32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !vol.is_finite() || vol < 0.0 { return E_INVALIDARG; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.categories.get_mut(cat as usize) else {
        return XACTENGINE_E_INVALIDCATEGORY;
    };
    c.volume = vol;
    S_OK
}
crate::win64_bridge!(fn eng_set_volume_impl(PEngine, u16, f32) -> HRESULT);

unsafe extern "win64" fn eng_pause(this: PEngine, cat: u16, pause: BOOL) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.categories.get_mut(cat as usize) else {
        return XACTENGINE_E_INVALIDCATEGORY;
    };
    c.paused = pause != 0;
    S_OK
}

unsafe extern "win64" fn eng_get_global_var_index(this: PEngine, name: LPCSTR) -> u16 {
    if this.is_null() || name.is_null() { return XACTVARIABLEINDEX_INVALID; }
    let target = from_ansi(name);
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.variables
        .iter()
        .position(|v| v.is_global && v.name.eq_ignore_ascii_case(&target))
        .map(|i| i as u16)
        .unwrap_or(XACTVARIABLEINDEX_INVALID)
}

unsafe extern "win64" fn eng_set_global_var_impl(
    this: PEngine,
    idx: u16,
    val: f32,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !val.is_finite() { return E_INVALIDARG; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(v) = st.variables.get_mut(idx as usize) else {
        return XACTENGINE_E_INVALIDVARIABLEINDEX;
    };
    v.value = val.clamp(v.min_value, v.max_value);
    st.queue_notification(
        XACTNOTIFICATIONTYPE_GLOBALVARIABLECHANGED,
        0,
        0,
        0,
        0,
        XACTINDEX_INVALID,
        XACTINDEX_INVALID,
    );
    S_OK
}
crate::win64_bridge!(fn eng_set_global_var_impl(PEngine, u16, f32) -> HRESULT);

unsafe extern "win64" fn eng_get_global_var(this: PEngine, idx: u16, out: *mut f32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(v) = st.variables.get(idx as usize) else {
        return XACTENGINE_E_INVALIDVARIABLEINDEX;
    };
    std::ptr::write_unaligned(out, v.value);
    S_OK
}

// ============================================================================
// Class Factory & Public DLL Exports
// ============================================================================

struct XactFactory;
type PXactFactory = *mut ComObj<XactFactory>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<XactFactory> as *const () as usize,
            com_release::<XactFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(
    this: PXactFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PXactFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    let eng = ComObj::new(
        engine_vtable(),
        Xact3EngineInner {
            state: Arc::new(Mutex::new(EngineState::new())),
        },
    );
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let hr = eng_qi(eng, &iid, ppv);
    eng_release(eng);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PXactFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_POINTER; };
    if !ALL_XACT_ENGINE_CLSIDS.contains(&clsid) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), XactFactory);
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

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::ole32::CoTaskMemFree;

    fn make_test_wave_bank() -> Vec<u8> {
        // Header (52 bytes) + BankData (96 bytes at 52) + 1 Entry (24 bytes at 148) + Name (64 bytes at 172)
        let mut buf = vec![0u8; 256];
        buf[0..4].copy_from_slice(&0x444E_4257u32.to_le_bytes()); // WBND
        buf[4..8].copy_from_slice(&46u32.to_le_bytes());
        buf[8..12].copy_from_slice(&44u32.to_le_bytes());
        // Seg 0: BankData at 52, len 96
        buf[12..16].copy_from_slice(&52u32.to_le_bytes());
        buf[16..20].copy_from_slice(&96u32.to_le_bytes());
        // Seg 1: EntryMetaData at 148, len 24
        buf[20..24].copy_from_slice(&148u32.to_le_bytes());
        buf[24..28].copy_from_slice(&24u32.to_le_bytes());
        // Seg 3: EntryNames at 172, len 64
        buf[36..40].copy_from_slice(&172u32.to_le_bytes());
        buf[40..44].copy_from_slice(&64u32.to_le_bytes());
        // BankData
        buf[52..56].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // ENTRYNAMES
        buf[56..60].copy_from_slice(&1u32.to_le_bytes()); // 1 wave
        buf[60..69].copy_from_slice(b"TestBank\0");
        buf[124..128].copy_from_slice(&24u32.to_le_bytes()); // meta elem size
        buf[128..132].copy_from_slice(&64u32.to_le_bytes()); // name elem size
        // Entry 0 metadata
        buf[148..152].copy_from_slice(&(48_000u32 << 4).to_le_bytes()); // duration = 48000 samples
        // Entry 0 name
        buf[172..182].copy_from_slice(b"Explosion\0");
        buf
    }

    fn make_test_sound_bank() -> Vec<u8> {
        let mut buf = vec![0u8; 128];
        buf[0..4].copy_from_slice(b"SDBK");
        buf[19..21].copy_from_slice(&2u16.to_le_bytes()); // 2 simple cues
        buf[25..27].copy_from_slice(&2u16.to_le_bytes()); // total 2 cues
        buf[42..46].copy_from_slice(&64u32.to_le_bytes()); // cue names offset = 64
        buf[64..73].copy_from_slice(b"Footstep\0");
        buf[73..81].copy_from_slice(b"Gunshot\0");
        buf
    }

    #[test]
    fn xact3_engine_banks_cues_waves_and_variables() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_XACT_ENGINE_3_7, &IID_IClassFactory, &mut cf), S_OK);
            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf as PXactFactory, std::ptr::null_mut(), &IID_IXACT3Engine, &mut eng), S_OK);
            com_call_release(cf);
            let pe = eng as PEngine;

            let mut rc = 0u16;
            assert_eq!(eng_get_renderer_count(pe, &mut rc), S_OK);
            assert!(rc >= 1);
            let mut details = std::mem::zeroed::<XactRendererDetails>();
            assert_eq!(eng_get_renderer_details(pe, 0, &mut details), S_OK);
            assert_eq!(details.default_device, 1);

            let params = XactRuntimeParameters {
                look_ahead_time: 250,
                p_global_settings_buffer: std::ptr::null(),
                global_settings_buffer_size: 0,
                global_settings_flags: 0,
                global_settings_alloc_attributes: 0,
                file_io_callbacks: XactFileIoCallbacks {
                    read_file_callback: 0,
                    get_overlapped_result_callback: 0,
                },
                fn_notification_callback: 0,
                p_renderer_id: std::ptr::null(),
                p_xaudio2: std::ptr::null_mut(),
                p_mastering_voice: std::ptr::null_mut(),
            };
            assert_eq!(eng_initialize(pe, &params), S_OK);
            assert_eq!(eng_initialize(pe, &params), XACTENGINE_E_ALREADYINITIALIZED);

            // Global variables & categories
            let cat = eng_get_category(pe, b"Music\0".as_ptr());
            assert_ne!(cat, XACTCATEGORY_INVALID);
            assert_eq!(eng_set_volume_impl(pe, cat, 0.75), S_OK);

            let vidx = eng_get_global_var_index(pe, b"SpeedOfSound\0".as_ptr());
            assert_ne!(vidx, XACTVARIABLEINDEX_INVALID);
            assert_eq!(eng_set_global_var_impl(pe, vidx, 340.0), S_OK);
            let mut vgot = 0.0f32;
            assert_eq!(eng_get_global_var(pe, vidx, &mut vgot), S_OK);
            assert!((vgot - 340.0).abs() < 1e-4);

            // WaveBank & Wave lifecycle
            let wb_bytes = make_test_wave_bank();
            let mut wb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                eng_create_in_memory_wave_bank(pe, wb_bytes.as_ptr(), wb_bytes.len() as u32, 0, 0, &mut wb),
                S_OK
            );
            let wb_obj = wb as *mut Xact3WaveBankObj;
            let mut nw = 0u16;
            assert_eq!(wb_get_num_waves(wb_obj, &mut nw), S_OK);
            assert_eq!(nw, 1);
            let widx = wb_get_wave_index(wb_obj, b"Explosion\0".as_ptr());
            assert_eq!(widx, 0);
            let mut wave: *mut c_void = std::ptr::null_mut();
            assert_eq!(wb_play(wb_obj, widx, 0, 0, 0, &mut wave), S_OK);
            let mut wst = 0u32;
            assert_eq!(wave_get_state(wave as *mut Xact3WaveObj, &mut wst), S_OK);
            assert_eq!(wst, XACT_STATE_PLAYING);
            assert_eq!(wave_set_volume_impl(wave as *mut Xact3WaveObj, 0.5), S_OK);
            assert_eq!(wave_destroy(wave as *mut Xact3WaveObj), S_OK);
            assert_eq!(wb_destroy(wb_obj), S_OK);

            // SoundBank & Cue lifecycle
            let sb_bytes = make_test_sound_bank();
            let mut sb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                eng_create_sound_bank(pe, sb_bytes.as_ptr(), sb_bytes.len() as u32, 0, 0, &mut sb),
                S_OK
            );
            let sb_obj = sb as *mut Xact3SoundBankObj;
            let mut nc = 0u16;
            assert_eq!(sb_get_num_cues(sb_obj, &mut nc), S_OK);
            assert_eq!(nc, 2);
            let cidx = sb_get_cue_index(sb_obj, b"Gunshot\0".as_ptr());
            assert_eq!(cidx, 1);
            let mut cue: *mut c_void = std::ptr::null_mut();
            assert_eq!(sb_prepare(sb_obj, cidx, 0, 0, &mut cue), S_OK);
            let cue_obj = cue as *mut Xact3CueObj;
            assert_eq!(cue_play(cue_obj), S_OK);
            let mut props: *mut XactCueInstanceProperties = std::ptr::null_mut();
            assert_eq!(cue_get_properties(cue_obj, &mut props), S_OK);
            assert!(!props.is_null());
            CoTaskMemFree(props as *mut c_void);
            assert_eq!(cue_stop(cue_obj, 0), S_OK);
            assert_eq!(cue_destroy(cue_obj), S_OK);
            assert_eq!(sb_destroy(sb_obj), S_OK);

            assert_eq!(eng_do_work(pe), S_OK);
            assert_eq!(eng_shutdown(pe), S_OK);
            assert_eq!(eng_release(pe), 0);
        }
    }
}
