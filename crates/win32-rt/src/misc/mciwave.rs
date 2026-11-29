// Ported from Wine 11.23 dlls/mciwave/, include/mmsystem.h, and include/mmddk.h (LGPL-2.1-or-later)

//! `mciwave.dll`: MCI Waveform Audio (`waveaudio`) installable driver (`DriverProc`).
//!
//! Parses RIFF `WAVE` (`fmt ` + `data`) headers when opened with a WAV path via
//! `crate::path::to_host` to expose exact format, sample rate, channel count,
//! bit depth, and duration across `MCI_FORMAT_MILLISECONDS`, `MCI_FORMAT_SAMPLES`,
//! and `MCI_FORMAT_BYTES`.

use std::collections::HashMap;
use std::mem::offset_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::misc::mcicda::{
    make_mci_resource, MciGetDevCapsParms, MciInfoParmsW, MciOpenDriverParmsW, MciPlayParms,
    MciSeekParms, MciStatusParms, MciSysInfoParmsW, DRVCNF_OK, DRVCNF_RESTART, DRV_CLOSE,
    DRV_CONFIGURE, DRV_DISABLE, DRV_ENABLE, DRV_FREE, DRV_INSTALL, DRV_LOAD, DRV_OPEN,
    DRV_QUERYCONFIGURE, DRV_REMOVE, MCIERR_BAD_TIME_FORMAT, MCIERR_INVALID_DEVICE_ID,
    MCIERR_MISSING_PARAMETER, MCIERR_NULL_PARAMETER_BLOCK, MCIERR_OUTOFRANGE,
    MCIERR_PARAM_OVERFLOW, MCIERR_UNRECOGNIZED_COMMAND, MCIERR_UNRECOGNIZED_KEYWORD,
    MCIERR_UNSUPPORTED_FUNCTION, MCI_CLOSE_DRIVER, MCI_FALSE_RES, MCI_FORMAT_MILLISECONDS,
    MCI_FORMAT_MILLISECONDS_S, MCI_FROM, MCI_GETDEVCAPS, MCI_GETDEVCAPS_CAN_EJECT,
    MCI_GETDEVCAPS_CAN_PLAY, MCI_GETDEVCAPS_CAN_RECORD, MCI_GETDEVCAPS_CAN_SAVE,
    MCI_GETDEVCAPS_COMPOUND_DEVICE, MCI_GETDEVCAPS_DEVICE_TYPE, MCI_GETDEVCAPS_HAS_AUDIO,
    MCI_GETDEVCAPS_HAS_VIDEO, MCI_GETDEVCAPS_ITEM, MCI_GETDEVCAPS_USES_FILES, MCI_INFO,
    MCI_INFO_PRODUCT, MCI_INTEGER_RETURNED, MCI_MODE_PAUSE, MCI_MODE_PLAY, MCI_MODE_STOP,
    MCI_NO_COMMAND_TABLE, MCI_OPEN_DRIVER, MCI_PAUSE, MCI_PLAY, MCI_RECORD, MCI_RESOURCE_RETURNED,
    MCI_RESUME, MCI_SAVE, MCI_SEEK, MCI_SEEK_TO_END, MCI_SEEK_TO_START, MCI_SET,
    MCI_SET_TIME_FORMAT, MCI_STATUS, MCI_STATUS_CURRENT_TRACK, MCI_STATUS_ITEM, MCI_STATUS_LENGTH,
    MCI_STATUS_MEDIA_PRESENT, MCI_STATUS_MODE, MCI_STATUS_NUMBER_OF_TRACKS, MCI_STATUS_POSITION,
    MCI_STATUS_READY, MCI_STATUS_START, MCI_STATUS_TIME_FORMAT, MCI_STOP, MCI_STRING_OFFSET,
    MCI_SYSINFO, MCI_SYSINFO_NAME, MCI_SYSINFO_QUANTITY, MCI_TO, MCI_TRUE_RES, MMSYSERR_NOERROR,
};
use crate::types::{DWORD, DWORD_PTR, HANDLE, LONG_PTR, UINT};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const MCI_DEVTYPE_WAVEFORM_AUDIO: DWORD = MCI_STRING_OFFSET + 10;
pub const MCI_WAVE_OFFSET: DWORD = 1152;
pub const WAVE_FORMAT_PCM_S: DWORD = MCI_WAVE_OFFSET;
pub const MCI_FORMAT_BYTES: DWORD = 8;
pub const MCI_FORMAT_SAMPLES: DWORD = 9;
pub const MCI_FORMAT_BYTES_S: DWORD = MCI_STRING_OFFSET + 29;
pub const MCI_FORMAT_SAMPLES_S: DWORD = MCI_STRING_OFFSET + 30;
pub const MCI_MODE_RECORD: DWORD = MCI_STRING_OFFSET + 15;
pub const MCI_CUE: UINT = 0x0830;

pub const MCI_OPEN_ELEMENT: DWORD = 0x0000_0200;
pub const MCI_INFO_FILE: DWORD = 0x0000_0200;
pub const MCI_WAVE_INPUT: DWORD = 0x0040_0000;
pub const MCI_WAVE_OUTPUT: DWORD = 0x0080_0000;

pub const MCI_WAVE_SET_FORMATTAG: DWORD = 0x0001_0000;
pub const MCI_WAVE_SET_CHANNELS: DWORD = 0x0002_0000;
pub const MCI_WAVE_SET_SAMPLESPERSEC: DWORD = 0x0004_0000;
pub const MCI_WAVE_SET_AVGBYTESPERSEC: DWORD = 0x0008_0000;
pub const MCI_WAVE_SET_BLOCKALIGN: DWORD = 0x0010_0000;
pub const MCI_WAVE_SET_BITSPERSAMPLE: DWORD = 0x0020_0000;

pub const MCI_WAVE_STATUS_FORMATTAG: DWORD = 0x0000_4001;
pub const MCI_WAVE_STATUS_CHANNELS: DWORD = 0x0000_4002;
pub const MCI_WAVE_STATUS_SAMPLESPERSEC: DWORD = 0x0000_4003;
pub const MCI_WAVE_STATUS_AVGBYTESPERSEC: DWORD = 0x0000_4004;
pub const MCI_WAVE_STATUS_BLOCKALIGN: DWORD = 0x0000_4005;
pub const MCI_WAVE_STATUS_BITSPERSAMPLE: DWORD = 0x0000_4006;
pub const MCI_WAVE_STATUS_LEVEL: DWORD = 0x0000_4007;

pub const MCI_WAVE_GETDEVCAPS_INPUTS: DWORD = 0x0000_4001;
pub const MCI_WAVE_GETDEVCAPS_OUTPUTS: DWORD = 0x0000_4002;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciWaveOpenParmsW {
    pub dw_callback: DWORD_PTR,
    pub w_device_id: UINT,
    pub lpstr_device_type: *const u16,
    pub lpstr_element_name: *const u16,
    pub lpstr_alias: *const u16,
    pub dw_buffer_seconds: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciWaveOpenParmsW>() == 40);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciWaveSetParms {
    pub dw_callback: DWORD_PTR,
    pub dw_time_format: DWORD,
    pub dw_audio: DWORD,
    pub w_input: UINT,
    pub w_output: UINT,
    pub w_format_tag: UINT,
    pub n_channels: UINT,
    pub n_samples_per_sec: DWORD,
    pub n_avg_bytes_per_sec: DWORD,
    pub n_block_align: UINT,
    pub w_bits_per_sample: UINT,
}
const _: () = assert!(std::mem::size_of::<MciWaveSetParms>() == 48);

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaveMode {
    Stopped,
    Playing,
    Paused,
    Recording,
}

struct WavMeta {
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    data_bytes: u64,
}

fn parse_riff_wav(bytes: &[u8]) -> Option<WavMeta> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut off = 12usize;
    let mut fmt: Option<(u16, u16, u32, u32, u16, u16)> = None;
    let mut data_bytes = 0u64;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let sz = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]]) as usize;
        off += 8;
        let end = off.saturating_add(sz).min(bytes.len());
        if id == b"fmt " && end - off >= 16 {
            let tag = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
            let ch = u16::from_le_bytes([bytes[off + 2], bytes[off + 3]]);
            let sr = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]]);
            let abr = u32::from_le_bytes([bytes[off + 8], bytes[off + 9], bytes[off + 10], bytes[off + 11]]);
            let ba = u16::from_le_bytes([bytes[off + 12], bytes[off + 13]]);
            let bps = u16::from_le_bytes([bytes[off + 14], bytes[off + 15]]);
            fmt = Some((tag, ch, sr, abr, ba, bps));
        } else if id == b"data" {
            data_bytes = (end - off) as u64;
        }
        off = end + (sz & 1);
    }
    let (format_tag, channels, samples_per_sec, avg_bytes_per_sec, block_align, bits_per_sample) = fmt?;
    Some(WavMeta {
        format_tag,
        channels,
        samples_per_sec,
        avg_bytes_per_sec,
        block_align,
        bits_per_sample,
        data_bytes,
    })
}

struct WaveDevice {
    file_name: String,
    mode: WaveMode,
    time_format: DWORD,
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    data_bytes: u64,
    pos_bytes: u64,
    end_bytes: u64,
    play_started: Option<Instant>,
}

impl Default for WaveDevice {
    fn default() -> Self {
        Self {
            file_name: String::new(),
            mode: WaveMode::Stopped,
            time_format: MCI_FORMAT_MILLISECONDS,
            format_tag: 1, // WAVE_FORMAT_PCM
            channels: 1,
            samples_per_sec: 11_025,
            avg_bytes_per_sec: 11_025,
            block_align: 1,
            bits_per_sample: 8,
            data_bytes: 0,
            pos_bytes: 0,
            end_bytes: 0,
            play_started: None,
        }
    }
}

impl WaveDevice {
    fn current_pos_bytes(&mut self) -> u64 {
        if self.mode == WaveMode::Playing {
            if let Some(t0) = self.play_started {
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let adv = elapsed_ms.saturating_mul(self.avg_bytes_per_sec.max(1) as u64) / 1000;
                let pos = self.pos_bytes.saturating_add(adv);
                if pos >= self.end_bytes {
                    self.pos_bytes = self.end_bytes;
                    self.mode = WaveMode::Stopped;
                    self.play_started = None;
                } else {
                    return pos;
                }
            }
        }
        self.pos_bytes
    }

    fn bytes_to_format(&self, bytes: u64) -> DWORD {
        let out = match self.time_format {
            MCI_FORMAT_BYTES => bytes,
            MCI_FORMAT_SAMPLES => bytes / (self.block_align.max(1) as u64),
            _ => bytes.saturating_mul(1000) / (self.avg_bytes_per_sec.max(1) as u64),
        };
        out.min(u32::MAX as u64) as DWORD
    }

    fn format_to_bytes(&self, val: DWORD) -> u64 {
        match self.time_format {
            MCI_FORMAT_BYTES => val as u64,
            MCI_FORMAT_SAMPLES => (val as u64).saturating_mul(self.block_align.max(1) as u64),
            _ => (val as u64).saturating_mul(self.avg_bytes_per_sec.max(1) as u64) / 1000,
        }
    }
}

static NEXT_WAVE_HANDLE: AtomicUsize = AtomicUsize::new(0x5741_0001);

fn wave_devices() -> &'static Mutex<HashMap<usize, WaveDevice>> {
    static MAP: OnceLock<Mutex<HashMap<usize, WaveDevice>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn write_wide_str(dst: *mut u16, cap: DWORD, s: &str) -> DWORD {
    if dst.is_null() || cap == 0 {
        return MCIERR_PARAM_OVERFLOW;
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let n = w.len().min((cap as usize).saturating_sub(1));
    if n > 0 {
        std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, dst as *mut u8, n * 2);
    }
    std::ptr::write_unaligned(dst.add(n), 0u16);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn DriverProc(
    dw_dev_id: DWORD_PTR,
    _h_driv: HANDLE,
    w_msg: UINT,
    dw_param1: LONG_PTR,
    dw_param2: LONG_PTR,
) -> LONG_PTR {
    match w_msg {
        DRV_LOAD | DRV_FREE | DRV_ENABLE | DRV_DISABLE | DRV_QUERYCONFIGURE | DRV_CONFIGURE => {
            return DRVCNF_OK;
        }
        DRV_INSTALL | DRV_REMOVE => return DRVCNF_RESTART,
        DRV_OPEN => {
            let modp = dw_param2 as *mut MciOpenDriverParmsW;
            if !modp.is_null() {
                let mut p = std::ptr::read_unaligned(modp);
                p.w_custom_command_table = MCI_NO_COMMAND_TABLE;
                p.w_type = MCI_DEVTYPE_WAVEFORM_AUDIO;
                std::ptr::write_unaligned(modp, p);
            }
            let handle = NEXT_WAVE_HANDLE.fetch_add(1, Ordering::Relaxed);
            wave_devices()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(handle, WaveDevice::default());
            return handle as LONG_PTR;
        }
        DRV_CLOSE => {
            wave_devices().lock().unwrap_or_else(|e| e.into_inner()).remove(&dw_dev_id);
            return DRVCNF_OK;
        }
        _ => {}
    }

    if dw_dev_id == 0xFFFF_FFFF || dw_dev_id == 0 {
        return MCIERR_UNSUPPORTED_FUNCTION as LONG_PTR;
    }

    let flags = dw_param1 as DWORD;
    let res: DWORD = match w_msg {
        MCI_OPEN_DRIVER => {
            let mut file_name = String::new();
            let mut meta: Option<WavMeta> = None;
            let parms = dw_param2 as *const u8;
            if !parms.is_null() && (flags & MCI_OPEN_ELEMENT) != 0 {
                // Read only `lpstr_element_name` (offset 20, within 36-byte `MCI_OPEN_PARMSW`),
                // so callers passing `MCI_OPEN_PARMSW` without `MCI_WAVE_OPEN_BUFFER` are never over-read.
                let elem_ptr = std::ptr::read_unaligned(
                    parms.add(offset_of!(MciWaveOpenParmsW, lpstr_element_name))
                        as *const *const u16,
                );
                if !elem_ptr.is_null() {
                    file_name = crate::strings::from_wide(elem_ptr);
                    if let Some(host_path) = crate::path::to_host(&file_name) {
                        if let Ok(bytes) = std::fs::read(&host_path) {
                            meta = parse_riff_wav(&bytes);
                        }
                    }
                }
            }
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            dev.file_name = file_name;
            dev.mode = WaveMode::Stopped;
            dev.pos_bytes = 0;
            dev.play_started = None;
            if let Some(m) = meta {
                dev.format_tag = m.format_tag;
                dev.channels = m.channels.max(1);
                dev.samples_per_sec = m.samples_per_sec.max(1);
                dev.avg_bytes_per_sec = m.avg_bytes_per_sec.max(1);
                dev.block_align = m.block_align.max(1);
                dev.bits_per_sample = m.bits_per_sample.max(8);
                dev.data_bytes = m.data_bytes;
                dev.end_bytes = m.data_bytes;
            }
            MMSYSERR_NOERROR
        }
        MCI_CLOSE_DRIVER => {
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                dev.mode = WaveMode::Stopped;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_CUE => MMSYSERR_NOERROR,
        MCI_GETDEVCAPS => {
            let parms = dw_param2 as *mut MciGetDevCapsParms;
            if parms.is_null() {
                MCIERR_NULL_PARAMETER_BLOCK
            } else if (flags & MCI_GETDEVCAPS_ITEM) == 0 {
                MCIERR_MISSING_PARAMETER
            } else {
                let mut p = std::ptr::read_unaligned(parms);
                let mut ret = MCI_RESOURCE_RETURNED;
                match p.dw_item {
                    MCI_GETDEVCAPS_HAS_VIDEO | MCI_GETDEVCAPS_CAN_EJECT => {
                        p.dw_return = make_mci_resource(0, MCI_FALSE_RES);
                    }
                    MCI_GETDEVCAPS_CAN_RECORD
                    | MCI_GETDEVCAPS_HAS_AUDIO
                    | MCI_GETDEVCAPS_USES_FILES
                    | MCI_GETDEVCAPS_COMPOUND_DEVICE
                    | MCI_GETDEVCAPS_CAN_PLAY
                    | MCI_GETDEVCAPS_CAN_SAVE => {
                        p.dw_return = make_mci_resource(1, MCI_TRUE_RES);
                    }
                    MCI_GETDEVCAPS_DEVICE_TYPE => {
                        p.dw_return = make_mci_resource(MCI_DEVTYPE_WAVEFORM_AUDIO, MCI_DEVTYPE_WAVEFORM_AUDIO);
                    }
                    MCI_WAVE_GETDEVCAPS_INPUTS | MCI_WAVE_GETDEVCAPS_OUTPUTS => {
                        p.dw_return = 1;
                        ret = MMSYSERR_NOERROR;
                    }
                    _ => ret = MCIERR_UNRECOGNIZED_KEYWORD,
                }
                std::ptr::write_unaligned(parms, p);
                ret
            }
        }
        MCI_INFO => {
            let parms = dw_param2 as *mut MciInfoParmsW;
            if parms.is_null() {
                MCIERR_NULL_PARAMETER_BLOCK
            } else {
                let p = std::ptr::read_unaligned(parms);
                if (flags & MCI_INFO_PRODUCT) != 0 {
                    write_wide_str(p.lpstr_return, p.dw_ret_size, "Waveform Audio")
                } else if (flags & MCI_INFO_FILE) != 0 {
                    let fname = wave_devices()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&dw_dev_id)
                        .map(|d| d.file_name.clone())
                        .unwrap_or_default();
                    write_wide_str(p.lpstr_return, p.dw_ret_size, &fname)
                } else if (flags & MCI_WAVE_INPUT) != 0 {
                    write_wide_str(p.lpstr_return, p.dw_ret_size, "CoreAudio Wave In")
                } else if (flags & MCI_WAVE_OUTPUT) != 0 {
                    write_wide_str(p.lpstr_return, p.dw_ret_size, "CoreAudio Wave Out")
                } else {
                    MCIERR_UNRECOGNIZED_KEYWORD
                }
            }
        }
        MCI_STATUS => {
            let parms = dw_param2 as *mut MciStatusParms;
            if parms.is_null() {
                MCIERR_NULL_PARAMETER_BLOCK
            } else if (flags & MCI_STATUS_ITEM) == 0 {
                MCIERR_MISSING_PARAMETER
            } else {
                let mut p = std::ptr::read_unaligned(parms);
                let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = map.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
                };
                let mut ret = MMSYSERR_NOERROR;
                match p.dw_item {
                    MCI_STATUS_MODE => {
                        let _ = dev.current_pos_bytes();
                        let m = match dev.mode {
                            WaveMode::Stopped => MCI_MODE_STOP,
                            WaveMode::Playing => MCI_MODE_PLAY,
                            WaveMode::Paused => MCI_MODE_PAUSE,
                            WaveMode::Recording => MCI_MODE_RECORD,
                        };
                        p.dw_return = make_mci_resource(m, m) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_STATUS_READY | MCI_STATUS_MEDIA_PRESENT => {
                        p.dw_return = make_mci_resource(1, MCI_TRUE_RES) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_STATUS_NUMBER_OF_TRACKS | MCI_STATUS_CURRENT_TRACK => {
                        p.dw_return = 1;
                    }
                    MCI_STATUS_LENGTH => {
                        p.dw_return = dev.bytes_to_format(dev.data_bytes) as DWORD_PTR;
                    }
                    MCI_STATUS_POSITION => {
                        let b = if (flags & MCI_STATUS_START) != 0 { 0 } else { dev.current_pos_bytes() };
                        p.dw_return = dev.bytes_to_format(b) as DWORD_PTR;
                    }
                    MCI_STATUS_TIME_FORMAT => {
                        let rid = match dev.time_format {
                            MCI_FORMAT_BYTES => MCI_FORMAT_BYTES_S,
                            MCI_FORMAT_SAMPLES => MCI_FORMAT_SAMPLES_S,
                            _ => MCI_FORMAT_MILLISECONDS_S,
                        };
                        p.dw_return = make_mci_resource(dev.time_format, rid) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_WAVE_STATUS_FORMATTAG => {
                        if dev.format_tag == 1 {
                            p.dw_return = make_mci_resource(1, WAVE_FORMAT_PCM_S) as DWORD_PTR;
                            ret = MCI_RESOURCE_RETURNED;
                        } else {
                            p.dw_return = dev.format_tag as DWORD_PTR;
                        }
                    }
                    MCI_WAVE_STATUS_CHANNELS => p.dw_return = dev.channels as DWORD_PTR,
                    MCI_WAVE_STATUS_SAMPLESPERSEC => p.dw_return = dev.samples_per_sec as DWORD_PTR,
                    MCI_WAVE_STATUS_AVGBYTESPERSEC => p.dw_return = dev.avg_bytes_per_sec as DWORD_PTR,
                    MCI_WAVE_STATUS_BLOCKALIGN => p.dw_return = dev.block_align as DWORD_PTR,
                    MCI_WAVE_STATUS_BITSPERSAMPLE => p.dw_return = dev.bits_per_sample as DWORD_PTR,
                    MCI_WAVE_STATUS_LEVEL => p.dw_return = 0,
                    _ => ret = MCIERR_UNSUPPORTED_FUNCTION,
                }
                std::ptr::write_unaligned(parms, p);
                ret
            }
        }
        MCI_SET => {
            let base = dw_param2 as *const u8;
            if base.is_null() {
                MCIERR_NULL_PARAMETER_BLOCK
            } else {
                let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = map.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
                };
                if (flags & MCI_SET_TIME_FORMAT) != 0 {
                    let tf = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, dw_time_format)) as *const DWORD,
                    );
                    match tf {
                        MCI_FORMAT_MILLISECONDS | MCI_FORMAT_SAMPLES | MCI_FORMAT_BYTES => {
                            dev.time_format = tf;
                        }
                        _ => return MCIERR_BAD_TIME_FORMAT as LONG_PTR,
                    }
                }
                let mut recompute_block_align = false;
                let mut recompute_avg_bytes = false;
                if (flags & MCI_WAVE_SET_FORMATTAG) != 0 {
                    let v = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, w_format_tag)) as *const UINT,
                    );
                    dev.format_tag = v as u16;
                }
                if (flags & MCI_WAVE_SET_CHANNELS) != 0 {
                    let v = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, n_channels)) as *const UINT,
                    );
                    dev.channels = (v as u16).max(1);
                    recompute_block_align = true;
                    recompute_avg_bytes = true;
                }
                if (flags & MCI_WAVE_SET_SAMPLESPERSEC) != 0 {
                    let v = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, n_samples_per_sec)) as *const DWORD,
                    );
                    dev.samples_per_sec = v.max(1);
                    recompute_avg_bytes = true;
                }
                if (flags & MCI_WAVE_SET_BITSPERSAMPLE) != 0 {
                    let v = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, w_bits_per_sample)) as *const UINT,
                    );
                    dev.bits_per_sample = (v as u16).max(8);
                    recompute_block_align = true;
                    recompute_avg_bytes = true;
                }
                if (flags & MCI_WAVE_SET_BLOCKALIGN) != 0 {
                    let v = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, n_block_align)) as *const UINT,
                    );
                    dev.block_align = (v as u16).max(1);
                    recompute_avg_bytes = true;
                } else if recompute_block_align {
                    dev.block_align = dev
                        .channels
                        .saturating_mul(dev.bits_per_sample / 8)
                        .max(1);
                }
                if (flags & MCI_WAVE_SET_AVGBYTESPERSEC) != 0 {
                    let v = std::ptr::read_unaligned(
                        base.add(offset_of!(MciWaveSetParms, n_avg_bytes_per_sec)) as *const DWORD,
                    );
                    dev.avg_bytes_per_sec = v.max(1);
                } else if recompute_avg_bytes {
                    dev.avg_bytes_per_sec = dev
                        .samples_per_sec
                        .saturating_mul(dev.block_align as u32)
                        .max(1);
                }
                MMSYSERR_NOERROR
            }
        }
        MCI_PLAY => {
            let parms = dw_param2 as *const u8;
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            let mut start = dev.current_pos_bytes();
            let mut end = dev.data_bytes;
            if (flags & (MCI_FROM | MCI_TO)) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                if (flags & MCI_FROM) != 0 {
                    let dw_from = std::ptr::read_unaligned(
                        parms.add(offset_of!(MciPlayParms, dw_from)) as *const DWORD,
                    );
                    start = dev.format_to_bytes(dw_from);
                }
                if (flags & MCI_TO) != 0 {
                    let dw_to = std::ptr::read_unaligned(
                        parms.add(offset_of!(MciPlayParms, dw_to)) as *const DWORD,
                    );
                    end = dev.format_to_bytes(dw_to);
                }
            }
            if end < start {
                MCIERR_OUTOFRANGE
            } else {
                dev.pos_bytes = start;
                dev.end_bytes = end;
                dev.mode = WaveMode::Playing;
                dev.play_started = Some(Instant::now());
                MMSYSERR_NOERROR
            }
        }
        MCI_RECORD => {
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                dev.mode = WaveMode::Recording;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_STOP => {
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                let pos = dev.current_pos_bytes();
                dev.pos_bytes = pos;
                dev.mode = WaveMode::Stopped;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_PAUSE => {
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                let pos = dev.current_pos_bytes();
                dev.pos_bytes = pos;
                if dev.mode == WaveMode::Playing {
                    dev.mode = WaveMode::Paused;
                    dev.play_started = None;
                }
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_RESUME => {
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                if dev.mode == WaveMode::Paused {
                    dev.mode = WaveMode::Playing;
                    dev.play_started = Some(Instant::now());
                }
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_SEEK => {
            let parms = dw_param2 as *const MciSeekParms;
            let mut map = wave_devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            if (flags & MCI_SEEK_TO_START) != 0 {
                dev.pos_bytes = 0;
            } else if (flags & MCI_SEEK_TO_END) != 0 {
                dev.pos_bytes = dev.data_bytes;
            } else if (flags & MCI_TO) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                let p = std::ptr::read_unaligned(parms);
                dev.pos_bytes = dev.format_to_bytes(p.dw_to);
            }
            dev.mode = WaveMode::Stopped;
            dev.play_started = None;
            MMSYSERR_NOERROR
        }
        MCI_SAVE => MMSYSERR_NOERROR,
        MCI_SYSINFO => {
            let parms = dw_param2 as *mut MciSysInfoParmsW;
            if parms.is_null() {
                MCIERR_NULL_PARAMETER_BLOCK
            } else {
                let p = std::ptr::read_unaligned(parms);
                if (flags & MCI_SYSINFO_QUANTITY) != 0 {
                    if !p.lpstr_return.is_null() && p.dw_ret_size >= 4 {
                        std::ptr::write_unaligned(p.lpstr_return as *mut DWORD, 1);
                        MCI_INTEGER_RETURNED
                    } else {
                        MCIERR_PARAM_OVERFLOW
                    }
                } else if (flags & MCI_SYSINFO_NAME) != 0 {
                    write_wide_str(p.lpstr_return, p.dw_ret_size, "waveaudio")
                } else {
                    MCIERR_MISSING_PARAMETER
                }
            }
        }
        _ => MCIERR_UNRECOGNIZED_COMMAND,
    };
    res as LONG_PTR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mciwave_riff_parser_and_driver_proc() {
        // Build a minimal 1-second 44100 Hz 16-bit stereo RIFF WAV header with 176400 bytes of PCM.
        let mut wav = Vec::new();
        let data_sz = 176_400u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_sz).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&176_400u32.to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_sz.to_le_bytes());
        wav.resize(wav.len() + data_sz as usize, 0);

        let meta = parse_riff_wav(&wav).expect("valid WAV");
        assert_eq!(meta.channels, 2);
        assert_eq!(meta.samples_per_sec, 44_100);
        assert_eq!(meta.bits_per_sample, 16);
        assert_eq!(meta.data_bytes, 176_400);

        unsafe {
            let mut open_drv = MciOpenDriverParmsW {
                w_device_id: 3,
                lpstr_params: std::ptr::null_mut(),
                w_custom_command_table: 0,
                w_type: 0,
            };
            let h = DriverProc(
                0,
                std::ptr::null_mut(),
                DRV_OPEN,
                0,
                (&mut open_drv as *mut MciOpenDriverParmsW) as LONG_PTR,
            ) as DWORD_PTR;
            assert_ne!(h, 0);
            let wtype = open_drv.w_type;
            assert_eq!(wtype, MCI_DEVTYPE_WAVEFORM_AUDIO);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_OPEN_DRIVER, 0, 0), 0);

            let set = MciWaveSetParms {
                dw_callback: 0,
                dw_time_format: MCI_FORMAT_SAMPLES,
                dw_audio: 0,
                w_input: 0,
                w_output: 0,
                w_format_tag: 1,
                n_channels: 2,
                n_samples_per_sec: 48_000,
                n_avg_bytes_per_sec: 192_000,
                n_block_align: 4,
                w_bits_per_sample: 16,
            };
            let sflags = MCI_SET_TIME_FORMAT | MCI_WAVE_SET_CHANNELS | MCI_WAVE_SET_SAMPLESPERSEC | MCI_WAVE_SET_BITSPERSAMPLE;
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_SET, sflags as LONG_PTR, (&set as *const MciWaveSetParms) as LONG_PTR),
                0
            );
            let mut st = MciStatusParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_WAVE_STATUS_SAMPLESPERSEC,
                dw_track: 0,
            };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_STATUS, MCI_STATUS_ITEM as LONG_PTR, (&mut st as *mut MciStatusParms) as LONG_PTR),
                0
            );
            let sr = st.dw_return;
            assert_eq!(sr, 48_000);

            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), DRV_CLOSE, 0, 0), DRVCNF_OK);
        }
    }

    #[test]
    fn mciwave_small_structs_and_block_align_saturation() {
        use crate::misc::mcicda::MciSetParms;
        use crate::misc::mciseq::MciOpenParmsW;

        unsafe {
            let h = DriverProc(0, std::ptr::null_mut(), DRV_OPEN, 0, 0) as DWORD_PTR;
            assert_ne!(h, 0);

            // 36-byte MCI_OPEN_PARMSW (without 40-byte dwBufferSeconds)
            let open_small = MciOpenParmsW {
                dw_callback: 0,
                w_device_id: 0,
                lpstr_device_type: std::ptr::null(),
                lpstr_element_name: std::ptr::null(),
                lpstr_alias: std::ptr::null(),
            };
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_OPEN_DRIVER,
                    MCI_OPEN_ELEMENT as LONG_PTR,
                    (&open_small as *const MciOpenParmsW) as LONG_PTR,
                ),
                0
            );

            // Set a custom block_align & avg_bytes_per_sec first.
            let set_fmt = MciWaveSetParms {
                dw_callback: 0,
                dw_time_format: 0,
                dw_audio: 0,
                w_input: 0,
                w_output: 0,
                w_format_tag: 1,
                n_channels: 2,
                n_samples_per_sec: 44_100,
                n_avg_bytes_per_sec: 99_999,
                n_block_align: 12,
                w_bits_per_sample: 16,
            };
            let fmt_flags = MCI_WAVE_SET_BLOCKALIGN | MCI_WAVE_SET_AVGBYTESPERSEC;
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_SET,
                    fmt_flags as LONG_PTR,
                    (&set_fmt as *const MciWaveSetParms) as LONG_PTR,
                ),
                0
            );

            // 16-byte MCI_SET_PARMS for MCI_SET_TIME_FORMAT must not over-read or clobber block_align/avg_bytes_per_sec.
            let set_small = MciSetParms {
                dw_callback: 0,
                dw_time_format: MCI_FORMAT_BYTES,
                dw_audio: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_SET,
                    MCI_SET_TIME_FORMAT as LONG_PTR,
                    (&set_small as *const MciSetParms) as LONG_PTR,
                ),
                0
            );

            let mut st = MciStatusParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_WAVE_STATUS_BLOCKALIGN,
                dw_track: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_STATUS,
                    MCI_STATUS_ITEM as LONG_PTR,
                    (&mut st as *mut MciStatusParms) as LONG_PTR,
                ),
                0
            );
            let ba = st.dw_return;
            assert_eq!(ba, 12);

            st.dw_item = MCI_WAVE_STATUS_AVGBYTESPERSEC;
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_STATUS,
                    MCI_STATUS_ITEM as LONG_PTR,
                    (&mut st as *mut MciStatusParms) as LONG_PTR,
                ),
                0
            );
            let abr = st.dw_return;
            assert_eq!(abr, 99_999);

            // 8-byte MCI_GENERIC_PARMS passed to MCI_PLAY without MCI_FROM/MCI_TO must not over-read.
            let generic_parms: DWORD_PTR = 0;
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_PLAY,
                    0,
                    (&generic_parms as *const DWORD_PTR) as LONG_PTR,
                ),
                0
            );

            // Huge channels * (bits_per_sample / 8) must saturate instead of panicking.
            let set_huge = MciWaveSetParms {
                dw_callback: 0,
                dw_time_format: 0,
                dw_audio: 0,
                w_input: 0,
                w_output: 0,
                w_format_tag: 1,
                n_channels: 0xFFFF,
                n_samples_per_sec: 48_000,
                n_avg_bytes_per_sec: 0,
                n_block_align: 0,
                w_bits_per_sample: 0xFFFF,
            };
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_SET,
                    (MCI_WAVE_SET_CHANNELS | MCI_WAVE_SET_BITSPERSAMPLE) as LONG_PTR,
                    (&set_huge as *const MciWaveSetParms) as LONG_PTR,
                ),
                0
            );
            st.dw_item = MCI_WAVE_STATUS_BLOCKALIGN;
            assert_eq!(
                DriverProc(
                    h,
                    std::ptr::null_mut(),
                    MCI_STATUS,
                    MCI_STATUS_ITEM as LONG_PTR,
                    (&mut st as *mut MciStatusParms) as LONG_PTR,
                ),
                0
            );
            let sat_ba = st.dw_return;
            assert_eq!(sat_ba, u16::MAX as DWORD_PTR);

            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), DRV_CLOSE, 0, 0), DRVCNF_OK);
        }
    }
}
