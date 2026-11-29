// Ported from Wine 11.23 dlls/mciseq/, include/mmsystem.h, and include/mmddk.h (LGPL-2.1-or-later)

//! `mciseq.dll`: MCI MIDI Sequencer (`sequencer`) installable driver (`DriverProc`).
//!
//! Parses Standard MIDI File (`MThd` / `MTrk`) headers when opened with a file
//! path via `crate::path::to_host` to compute real PPQN/SMPTE division, tempo,
//! and track duration, and handles all standard `DRV_*` and `MCI_*` commands.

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
    MCIERR_PARAM_OVERFLOW, MCIERR_UNRECOGNIZED_KEYWORD, MCIERR_UNSUPPORTED_FUNCTION,
    MCI_CLOSE_DRIVER, MCI_FALSE_RES, MCI_FORMAT_MILLISECONDS, MCI_FORMAT_MILLISECONDS_S,
    MCI_FROM, MCI_GETDEVCAPS, MCI_GETDEVCAPS_CAN_EJECT, MCI_GETDEVCAPS_CAN_PLAY,
    MCI_GETDEVCAPS_CAN_RECORD, MCI_GETDEVCAPS_CAN_SAVE, MCI_GETDEVCAPS_COMPOUND_DEVICE,
    MCI_GETDEVCAPS_DEVICE_TYPE, MCI_GETDEVCAPS_HAS_AUDIO, MCI_GETDEVCAPS_HAS_VIDEO,
    MCI_GETDEVCAPS_ITEM, MCI_GETDEVCAPS_USES_FILES, MCI_INFO, MCI_INFO_PRODUCT,
    MCI_INTEGER_RETURNED, MCI_MODE_PAUSE, MCI_MODE_PLAY, MCI_MODE_STOP, MCI_NO_COMMAND_TABLE,
    MCI_OPEN_DRIVER, MCI_PAUSE, MCI_PLAY, MCI_RESOURCE_RETURNED, MCI_RESUME, MCI_SEEK,
    MCI_SEEK_TO_END, MCI_SEEK_TO_START, MCI_SET, MCI_SET_TIME_FORMAT, MCI_STATUS,
    MCI_STATUS_CURRENT_TRACK, MCI_STATUS_ITEM, MCI_STATUS_LENGTH, MCI_STATUS_MEDIA_PRESENT,
    MCI_STATUS_MODE, MCI_STATUS_NUMBER_OF_TRACKS, MCI_STATUS_POSITION, MCI_STATUS_READY,
    MCI_STATUS_START, MCI_STATUS_TIME_FORMAT, MCI_STOP, MCI_STRING_OFFSET, MCI_SYSINFO,
    MCI_SYSINFO_NAME, MCI_SYSINFO_QUANTITY, MCI_TO, MCI_TRUE_RES, MMSYSERR_NOERROR,
};
use crate::types::{DWORD, DWORD_PTR, HANDLE, LONG_PTR, UINT};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const MCI_DEVTYPE_SEQUENCER: DWORD = MCI_STRING_OFFSET + 11;
pub const MCI_SEQ_OFFSET: DWORD = 1216;
pub const MCI_SEQ_DIV_PPQN: DWORD = MCI_SEQ_OFFSET;
pub const MCI_SEQ_DIV_SMPTE_24: DWORD = MCI_SEQ_OFFSET + 1;
pub const MCI_SEQ_DIV_SMPTE_25: DWORD = MCI_SEQ_OFFSET + 2;
pub const MCI_SEQ_DIV_SMPTE_30DROP: DWORD = MCI_SEQ_OFFSET + 3;
pub const MCI_SEQ_DIV_SMPTE_30: DWORD = MCI_SEQ_OFFSET + 4;
pub const MCI_SEQ_FORMAT_SONGPTR: DWORD = 0x4001;
pub const MCI_SEQ_FORMAT_SONGPTR_S: DWORD = MCI_SEQ_OFFSET + 9;
pub const MCI_SEQ_NONE: DWORD = 65533;
pub const MCI_SEQ_NONE_S: DWORD = MCI_SEQ_OFFSET + 10;
pub const MIDIMAPPER_S: DWORD = MCI_SEQ_OFFSET + 11;

pub const MCI_OPEN_ELEMENT: DWORD = 0x0000_0200;
pub const MCI_INFO_FILE: DWORD = 0x0000_0200;

pub const MCI_SEQ_STATUS_TEMPO: DWORD = 0x0000_4002;
pub const MCI_SEQ_STATUS_PORT: DWORD = 0x0000_4003;
pub const MCI_SEQ_STATUS_SLAVE: DWORD = 0x0000_4007;
pub const MCI_SEQ_STATUS_MASTER: DWORD = 0x0000_4008;
pub const MCI_SEQ_STATUS_OFFSET: DWORD = 0x0000_4009;
pub const MCI_SEQ_STATUS_DIVTYPE: DWORD = 0x0000_400A;

pub const MCI_SEQ_SET_TEMPO: DWORD = 0x0001_0000;
pub const MCI_SEQ_SET_PORT: DWORD = 0x0002_0000;
pub const MCI_SEQ_SET_SLAVE: DWORD = 0x0004_0000;
pub const MCI_SEQ_SET_MASTER: DWORD = 0x0008_0000;
pub const MCI_SEQ_SET_OFFSET: DWORD = 0x0100_0000;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciOpenParmsW {
    pub dw_callback: DWORD_PTR,
    pub w_device_id: UINT,
    pub lpstr_device_type: *const u16,
    pub lpstr_element_name: *const u16,
    pub lpstr_alias: *const u16,
}
const _: () = assert!(std::mem::size_of::<MciOpenParmsW>() == 36);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciSeqSetParms {
    pub dw_callback: DWORD_PTR,
    pub dw_time_format: DWORD,
    pub dw_audio: DWORD,
    pub dw_tempo: DWORD,
    pub dw_port: DWORD,
    pub dw_slave: DWORD,
    pub dw_master: DWORD,
    pub dw_offset: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciSeqSetParms>() == 36);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeqMode {
    Stopped,
    Playing,
    Paused,
}

struct MidiHeaderMeta {
    div_type: DWORD,
    ppqn: u16,
    tempo_bpm: DWORD,
    duration_ms: u64,
}

fn parse_smf_metadata(data: &[u8]) -> Option<MidiHeaderMeta> {
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return None;
    }
    let hdr_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if hdr_len < 6 || 8 + hdr_len > data.len() {
        return None;
    }
    let division = u16::from_be_bytes([data[12], data[13]]);
    let (div_type, ppqn) = if (division & 0x8000) == 0 {
        (MCI_SEQ_DIV_PPQN, division.max(1))
    } else {
        let neg_fps = (division >> 8) as i8;
        let dt = match neg_fps {
            -24 => MCI_SEQ_DIV_SMPTE_24,
            -25 => MCI_SEQ_DIV_SMPTE_25,
            -29 => MCI_SEQ_DIV_SMPTE_30DROP,
            _ => MCI_SEQ_DIV_SMPTE_30,
        };
        (dt, 480)
    };
    // Walk MTrk chunks to estimate max tick count and initial tempo.
    let mut off = 8 + hdr_len;
    let mut max_ticks: u64 = 0;
    let mut us_per_quarter: u64 = 500_000; // 120 BPM default
    while off + 8 <= data.len() {
        let tag = &data[off..off + 4];
        let clen = u32::from_be_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]) as usize;
        off += 8;
        let end = off.saturating_add(clen).min(data.len());
        if tag == b"MTrk" {
            let mut p = off;
            let mut ticks = 0u64;
            let mut running = 0u8;
            while p < end {
                let mut delta = 0u64;
                for _ in 0..4 {
                    if p >= end { break; }
                    let b = data[p];
                    p += 1;
                    delta = (delta << 7) | (b & 0x7F) as u64;
                    if (b & 0x80) == 0 { break; }
                }
                ticks = ticks.saturating_add(delta);
                if p >= end { break; }
                let status = if data[p] & 0x80 != 0 {
                    let s = data[p];
                    p += 1;
                    if s < 0xF0 { running = s; }
                    s
                } else {
                    running
                };
                match status {
                    0xFF => {
                        if p + 1 > end { break; }
                        let meta_type = data[p];
                        p += 1;
                        let mut mlen = 0usize;
                        for _ in 0..4 {
                            if p >= end { break; }
                            let b = data[p];
                            p += 1;
                            mlen = (mlen << 7) | (b & 0x7F) as usize;
                            if (b & 0x80) == 0 { break; }
                        }
                        if meta_type == 0x51 && mlen == 3 && p + 3 <= end {
                            let v = ((data[p] as u64) << 16) | ((data[p + 1] as u64) << 8) | (data[p + 2] as u64);
                            if v > 0 { us_per_quarter = v; }
                        }
                        p = p.saturating_add(mlen).min(end);
                    }
                    0xF0 | 0xF7 => {
                        let mut slen = 0usize;
                        for _ in 0..4 {
                            if p >= end { break; }
                            let b = data[p];
                            p += 1;
                            slen = (slen << 7) | (b & 0x7F) as usize;
                            if (b & 0x80) == 0 { break; }
                        }
                        p = p.saturating_add(slen).min(end);
                    }
                    0xC0..=0xDF => { p = (p + 1).min(end); }
                    0x80..=0xBF | 0xE0..=0xEF => { p = (p + 2).min(end); }
                    _ => break,
                }
            }
            if ticks > max_ticks {
                max_ticks = ticks;
            }
        }
        off = end;
    }
    let duration_ms = (max_ticks.saturating_mul(us_per_quarter) / (ppqn as u64).max(1)) / 1000;
    let tempo_bpm = (60_000_000 / us_per_quarter.max(1)).clamp(1, 1000) as DWORD;
    Some(MidiHeaderMeta { div_type, ppqn, tempo_bpm, duration_ms })
}

struct SeqDevice {
    file_name: String,
    mode: SeqMode,
    time_format: DWORD,
    div_type: DWORD,
    ppqn: u16,
    tempo_bpm: DWORD,
    port: DWORD,
    master: DWORD,
    slave: DWORD,
    offset: DWORD,
    length_ms: u64,
    position_ms: u64,
    end_ms: u64,
    play_started: Option<Instant>,
}

impl Default for SeqDevice {
    fn default() -> Self {
        Self {
            file_name: String::new(),
            mode: SeqMode::Stopped,
            time_format: MCI_FORMAT_MILLISECONDS,
            div_type: MCI_SEQ_DIV_PPQN,
            ppqn: 480,
            tempo_bpm: 120,
            port: 0xFFFF_FFFF, // MIDI_MAPPER
            master: MCI_SEQ_NONE,
            slave: MCI_SEQ_NONE,
            offset: 0,
            length_ms: 0,
            position_ms: 0,
            end_ms: 0,
            play_started: None,
        }
    }
}

impl SeqDevice {
    fn current_pos_ms(&mut self) -> u64 {
        if self.mode == SeqMode::Playing {
            if let Some(t0) = self.play_started {
                let pos = self.position_ms.saturating_add(t0.elapsed().as_millis() as u64);
                if pos >= self.end_ms {
                    self.position_ms = self.end_ms;
                    self.mode = SeqMode::Stopped;
                    self.play_started = None;
                } else {
                    return pos;
                }
            }
        }
        self.position_ms
    }

    fn ms_to_cur_format(&self, ms: u64) -> DWORD {
        if self.time_format == MCI_SEQ_FORMAT_SONGPTR {
            // 1 song pointer unit = 1/4 of a quarter note (sixteenth note).
            let bpm = (self.tempo_bpm as u64).max(1);
            let ticks = ms.saturating_mul(bpm).saturating_mul(4) / 60_000;
            ticks.min(u32::MAX as u64) as DWORD
        } else {
            ms.min(u32::MAX as u64) as DWORD
        }
    }

    fn cur_format_to_ms(&self, val: DWORD) -> u64 {
        if self.time_format == MCI_SEQ_FORMAT_SONGPTR {
            let bpm = (self.tempo_bpm as u64).max(1);
            (val as u64).saturating_mul(60_000) / (bpm * 4)
        } else {
            val as u64
        }
    }
}

static NEXT_SEQ_HANDLE: AtomicUsize = AtomicUsize::new(0x5345_0001);

fn seq_devices() -> &'static Mutex<HashMap<usize, SeqDevice>> {
    static MAP: OnceLock<Mutex<HashMap<usize, SeqDevice>>> = OnceLock::new();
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
                p.w_type = MCI_DEVTYPE_SEQUENCER;
                std::ptr::write_unaligned(modp, p);
            }
            let handle = NEXT_SEQ_HANDLE.fetch_add(1, Ordering::Relaxed);
            seq_devices()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(handle, SeqDevice::default());
            return handle as LONG_PTR;
        }
        DRV_CLOSE => {
            seq_devices().lock().unwrap_or_else(|e| e.into_inner()).remove(&dw_dev_id);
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
            let mut meta: Option<MidiHeaderMeta> = None;
            let parms = dw_param2 as *const u8;
            if !parms.is_null() && (flags & MCI_OPEN_ELEMENT) != 0 {
                let elem_ptr = std::ptr::read_unaligned(
                    parms.add(offset_of!(MciOpenParmsW, lpstr_element_name)) as *const *const u16,
                );
                if !elem_ptr.is_null() {
                    file_name = crate::strings::from_wide(elem_ptr);
                    if let Some(host_path) = crate::path::to_host(&file_name) {
                        if let Ok(bytes) = std::fs::read(&host_path) {
                            meta = parse_smf_metadata(&bytes);
                        }
                    }
                }
            }
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            dev.file_name = file_name;
            dev.mode = SeqMode::Stopped;
            dev.position_ms = 0;
            dev.play_started = None;
            if let Some(m) = meta {
                dev.div_type = m.div_type;
                dev.ppqn = m.ppqn;
                dev.tempo_bpm = m.tempo_bpm;
                dev.length_ms = m.duration_ms;
                dev.end_ms = m.duration_ms;
            }
            MMSYSERR_NOERROR
        }
        MCI_CLOSE_DRIVER => {
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                dev.mode = SeqMode::Stopped;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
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
                    MCI_GETDEVCAPS_CAN_RECORD
                    | MCI_GETDEVCAPS_HAS_VIDEO
                    | MCI_GETDEVCAPS_CAN_EJECT
                    | MCI_GETDEVCAPS_CAN_SAVE => {
                        p.dw_return = make_mci_resource(0, MCI_FALSE_RES);
                    }
                    MCI_GETDEVCAPS_HAS_AUDIO
                    | MCI_GETDEVCAPS_USES_FILES
                    | MCI_GETDEVCAPS_COMPOUND_DEVICE
                    | MCI_GETDEVCAPS_CAN_PLAY => {
                        p.dw_return = make_mci_resource(1, MCI_TRUE_RES);
                    }
                    MCI_GETDEVCAPS_DEVICE_TYPE => {
                        p.dw_return = make_mci_resource(MCI_DEVTYPE_SEQUENCER, MCI_DEVTYPE_SEQUENCER);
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
                    write_wide_str(p.lpstr_return, p.dw_ret_size, "MIDI Sequencer")
                } else if (flags & MCI_INFO_FILE) != 0 {
                    let fname = seq_devices()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&dw_dev_id)
                        .map(|d| d.file_name.clone())
                        .unwrap_or_default();
                    write_wide_str(p.lpstr_return, p.dw_ret_size, &fname)
                } else {
                    MCIERR_MISSING_PARAMETER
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
                let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = map.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
                };
                let mut ret = MMSYSERR_NOERROR;
                match p.dw_item {
                    MCI_STATUS_MODE => {
                        let _ = dev.current_pos_ms();
                        let m = match dev.mode {
                            SeqMode::Stopped => MCI_MODE_STOP,
                            SeqMode::Playing => MCI_MODE_PLAY,
                            SeqMode::Paused => MCI_MODE_PAUSE,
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
                        p.dw_return = dev.ms_to_cur_format(dev.length_ms) as DWORD_PTR;
                    }
                    MCI_STATUS_POSITION => {
                        let pos = if (flags & MCI_STATUS_START) != 0 { 0 } else { dev.current_pos_ms() };
                        p.dw_return = dev.ms_to_cur_format(pos) as DWORD_PTR;
                    }
                    MCI_STATUS_TIME_FORMAT => {
                        let rid = if dev.time_format == MCI_SEQ_FORMAT_SONGPTR {
                            MCI_SEQ_FORMAT_SONGPTR_S
                        } else {
                            MCI_FORMAT_MILLISECONDS_S
                        };
                        p.dw_return = make_mci_resource(dev.time_format, rid) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_SEQ_STATUS_TEMPO => {
                        p.dw_return = dev.tempo_bpm as DWORD_PTR;
                    }
                    MCI_SEQ_STATUS_PORT => {
                        if dev.port == 0xFFFF_FFFF {
                            p.dw_return = make_mci_resource(dev.port, MIDIMAPPER_S) as DWORD_PTR;
                            ret = MCI_RESOURCE_RETURNED;
                        } else {
                            p.dw_return = dev.port as DWORD_PTR;
                        }
                    }
                    MCI_SEQ_STATUS_DIVTYPE => {
                        p.dw_return = make_mci_resource(dev.div_type, dev.div_type) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_SEQ_STATUS_MASTER => {
                        p.dw_return = make_mci_resource(dev.master, MCI_SEQ_NONE_S) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_SEQ_STATUS_SLAVE => {
                        p.dw_return = make_mci_resource(dev.slave, MCI_SEQ_NONE_S) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_SEQ_STATUS_OFFSET => {
                        p.dw_return = dev.offset as DWORD_PTR;
                    }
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
                let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = map.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
                };
                if (flags & MCI_SET_TIME_FORMAT) != 0 {
                    let tf = std::ptr::read_unaligned(
                        base.add(offset_of!(MciSeqSetParms, dw_time_format)) as *const DWORD,
                    );
                    match tf {
                        MCI_FORMAT_MILLISECONDS | MCI_SEQ_FORMAT_SONGPTR => {
                            dev.time_format = tf;
                        }
                        _ => return MCIERR_BAD_TIME_FORMAT as LONG_PTR,
                    }
                }
                if (flags & MCI_SEQ_SET_TEMPO) != 0 {
                    let tempo = std::ptr::read_unaligned(
                        base.add(offset_of!(MciSeqSetParms, dw_tempo)) as *const DWORD,
                    );
                    dev.tempo_bpm = tempo.max(1);
                }
                if (flags & MCI_SEQ_SET_PORT) != 0 {
                    dev.port = std::ptr::read_unaligned(
                        base.add(offset_of!(MciSeqSetParms, dw_port)) as *const DWORD,
                    );
                }
                if (flags & MCI_SEQ_SET_MASTER) != 0 {
                    dev.master = std::ptr::read_unaligned(
                        base.add(offset_of!(MciSeqSetParms, dw_master)) as *const DWORD,
                    );
                }
                if (flags & MCI_SEQ_SET_SLAVE) != 0 {
                    dev.slave = std::ptr::read_unaligned(
                        base.add(offset_of!(MciSeqSetParms, dw_slave)) as *const DWORD,
                    );
                }
                if (flags & MCI_SEQ_SET_OFFSET) != 0 {
                    dev.offset = std::ptr::read_unaligned(
                        base.add(offset_of!(MciSeqSetParms, dw_offset)) as *const DWORD,
                    );
                }
                MMSYSERR_NOERROR
            }
        }
        MCI_PLAY => {
            let parms = dw_param2 as *const u8;
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            let mut start = dev.current_pos_ms();
            let mut end = dev.length_ms;
            if (flags & (MCI_FROM | MCI_TO)) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                if (flags & MCI_FROM) != 0 {
                    let dw_from = std::ptr::read_unaligned(
                        parms.add(offset_of!(MciPlayParms, dw_from)) as *const DWORD,
                    );
                    start = dev.cur_format_to_ms(dw_from);
                }
                if (flags & MCI_TO) != 0 {
                    let dw_to = std::ptr::read_unaligned(
                        parms.add(offset_of!(MciPlayParms, dw_to)) as *const DWORD,
                    );
                    end = dev.cur_format_to_ms(dw_to);
                }
            }
            if end < start {
                MCIERR_OUTOFRANGE
            } else {
                dev.position_ms = start;
                dev.end_ms = end;
                dev.mode = SeqMode::Playing;
                dev.play_started = Some(Instant::now());
                MMSYSERR_NOERROR
            }
        }
        MCI_STOP => {
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                let pos = dev.current_pos_ms();
                dev.position_ms = pos;
                dev.mode = SeqMode::Stopped;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_PAUSE => {
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                let pos = dev.current_pos_ms();
                dev.position_ms = pos;
                if dev.mode == SeqMode::Playing {
                    dev.mode = SeqMode::Paused;
                    dev.play_started = None;
                }
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_RESUME => {
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                if dev.mode == SeqMode::Paused {
                    dev.mode = SeqMode::Playing;
                    dev.play_started = Some(Instant::now());
                }
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_SEEK => {
            let parms = dw_param2 as *const MciSeekParms;
            let mut map = seq_devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            if (flags & MCI_SEEK_TO_START) != 0 {
                dev.position_ms = 0;
            } else if (flags & MCI_SEEK_TO_END) != 0 {
                dev.position_ms = dev.length_ms;
            } else if (flags & MCI_TO) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                let p = std::ptr::read_unaligned(parms);
                dev.position_ms = dev.cur_format_to_ms(p.dw_to);
            }
            dev.mode = SeqMode::Stopped;
            dev.play_started = None;
            MMSYSERR_NOERROR
        }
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
                    write_wide_str(p.lpstr_return, p.dw_ret_size, "sequencer")
                } else {
                    MCIERR_MISSING_PARAMETER
                }
            }
        }
        _ => MCIERR_UNSUPPORTED_FUNCTION,
    };
    res as LONG_PTR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mciseq_smf_parser_and_driver_proc() {
        // Minimal valid SMF: 1 track, 480 PPQN, tempo 120 BPM (500000 us), 960 ticks (= 1000 ms).
        let smf: &[u8] = &[
            b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0x01, 0xE0,
            b'M', b'T', b'r', b'k', 0, 0, 0, 13,
            0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // tempo = 500000 us
            0x87, 0x40, 0xFF, 0x2F, 0x00,             // delta 960 ticks, end of track
            0x00,
        ];
        let meta = parse_smf_metadata(smf).expect("valid SMF");
        assert_eq!(meta.ppqn, 480);
        assert_eq!(meta.tempo_bpm, 120);
        assert_eq!(meta.duration_ms, 1000);

        unsafe {
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_LOAD, 0, 0), DRVCNF_OK);
            let mut open_drv = MciOpenDriverParmsW {
                w_device_id: 2,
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
            assert_eq!(wtype, MCI_DEVTYPE_SEQUENCER);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_OPEN_DRIVER, 0, 0), 0);

            let set = MciSeqSetParms {
                dw_callback: 0,
                dw_time_format: MCI_FORMAT_MILLISECONDS,
                dw_audio: 0,
                dw_tempo: 140,
                dw_port: 0,
                dw_slave: 0,
                dw_master: 0,
                dw_offset: 0,
            };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_SET, MCI_SEQ_SET_TEMPO as LONG_PTR, (&set as *const MciSeqSetParms) as LONG_PTR),
                0
            );
            let mut status = MciStatusParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_SEQ_STATUS_TEMPO,
                dw_track: 0,
            };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_STATUS, MCI_STATUS_ITEM as LONG_PTR, (&mut status as *mut MciStatusParms) as LONG_PTR),
                0
            );
            let ret_tempo = status.dw_return;
            assert_eq!(ret_tempo, 140);

            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), DRV_CLOSE, 0, 0), DRVCNF_OK);
        }
    }

    #[test]
    fn mciseq_small_set_and_generic_play_parms() {
        use crate::misc::mcicda::MciSetParms;

        unsafe {
            let h = DriverProc(0, std::ptr::null_mut(), DRV_OPEN, 0, 0) as DWORD_PTR;
            assert_ne!(h, 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_OPEN_DRIVER, 0, 0), 0);

            // 16-byte MCI_SET_PARMS (smaller than 36-byte MciSeqSetParms)
            let set_small = MciSetParms {
                dw_callback: 0,
                dw_time_format: MCI_SEQ_FORMAT_SONGPTR,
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

            // 8-byte MCI_GENERIC_PARMS passed to MCI_PLAY without MCI_FROM/MCI_TO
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

            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), DRV_CLOSE, 0, 0), DRVCNF_OK);
        }
    }
}
