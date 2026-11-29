// Ported from Wine 11.23 dlls/mcicda/, include/mmsystem.h, and include/mmddk.h (LGPL-2.1-or-later)

//! `mcicda.dll`: MCI CD-Audio (`cdaudio`) installable driver (`DriverProc`).
//!
//! Handles `DRV_LOAD`/`DRV_FREE`/`DRV_OPEN`/`DRV_CLOSE`/`DRV_ENABLE`/`DRV_DISABLE`
//! and MCI commands `MCI_OPEN_DRIVER`, `MCI_CLOSE_DRIVER`, `MCI_GETDEVCAPS`,
//! `MCI_INFO`, `MCI_STATUS`, `MCI_SET`, `MCI_PLAY`, `MCI_STOP`, `MCI_PAUSE`,
//! `MCI_RESUME`, `MCI_SEEK`, and `MCI_SYSINFO` with MSF/TMSF/ms time conversion
//! and playback position tracking.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::types::{DWORD, DWORD_PTR, HANDLE, LONG_PTR, UINT};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants & Packed MCI Structures (mmsystem.h / mmddk.h)
// ============================================================================

pub const DRV_LOAD: UINT = 0x0001;
pub const DRV_ENABLE: UINT = 0x0002;
pub const DRV_OPEN: UINT = 0x0003;
pub const DRV_CLOSE: UINT = 0x0004;
pub const DRV_DISABLE: UINT = 0x0005;
pub const DRV_FREE: UINT = 0x0006;
pub const DRV_CONFIGURE: UINT = 0x0007;
pub const DRV_QUERYCONFIGURE: UINT = 0x0008;
pub const DRV_INSTALL: UINT = 0x0009;
pub const DRV_REMOVE: UINT = 0x000A;

pub const DRVCNF_OK: LONG_PTR = 1;
pub const DRVCNF_RESTART: LONG_PTR = 2;

pub const MMSYSERR_NOERROR: DWORD = 0;
pub const MCIERR_BASE: DWORD = 256;
pub const MCIERR_INVALID_DEVICE_ID: DWORD = MCIERR_BASE + 1;
pub const MCIERR_UNRECOGNIZED_KEYWORD: DWORD = MCIERR_BASE + 3;
pub const MCIERR_UNRECOGNIZED_COMMAND: DWORD = MCIERR_BASE + 5;
pub const MCIERR_PARAM_OVERFLOW: DWORD = MCIERR_BASE + 12;
pub const MCIERR_MISSING_PARAMETER: DWORD = MCIERR_BASE + 17;
pub const MCIERR_UNSUPPORTED_FUNCTION: DWORD = MCIERR_BASE + 18;
pub const MCIERR_OUTOFRANGE: DWORD = MCIERR_BASE + 26;
pub const MCIERR_BAD_TIME_FORMAT: DWORD = MCIERR_BASE + 37;
pub const MCIERR_NULL_PARAMETER_BLOCK: DWORD = MCIERR_BASE + 41;

pub const MCI_OPEN_DRIVER: UINT = 0x0801;
pub const MCI_CLOSE_DRIVER: UINT = 0x0802;
pub const MCI_PLAY: UINT = 0x0806;
pub const MCI_SEEK: UINT = 0x0807;
pub const MCI_STOP: UINT = 0x0808;
pub const MCI_PAUSE: UINT = 0x0809;
pub const MCI_INFO: UINT = 0x080A;
pub const MCI_GETDEVCAPS: UINT = 0x080B;
pub const MCI_SET: UINT = 0x080D;
pub const MCI_RECORD: UINT = 0x080F;
pub const MCI_SYSINFO: UINT = 0x0810;
pub const MCI_SAVE: UINT = 0x0813;
pub const MCI_STATUS: UINT = 0x0814;
pub const MCI_LOAD: UINT = 0x0850;
pub const MCI_RESUME: UINT = 0x0855;

pub const MCI_STRING_OFFSET: DWORD = 512;
pub const MCI_CD_OFFSET: DWORD = 1088;
pub const MCI_NO_COMMAND_TABLE: UINT = 0xFFFF;

pub const MCI_DEVTYPE_CD_AUDIO: DWORD = MCI_STRING_OFFSET + 4;
pub const MCI_MODE_STOP: DWORD = MCI_STRING_OFFSET + 13;
pub const MCI_MODE_PLAY: DWORD = MCI_STRING_OFFSET + 14;
pub const MCI_MODE_PAUSE: DWORD = MCI_STRING_OFFSET + 17;
pub const MCI_MODE_OPEN: DWORD = MCI_STRING_OFFSET + 18;
pub const MCI_FALSE_RES: DWORD = MCI_STRING_OFFSET + 19;
pub const MCI_TRUE_RES: DWORD = MCI_STRING_OFFSET + 20;
pub const MCI_FORMAT_MILLISECONDS_S: DWORD = MCI_STRING_OFFSET + 21;
pub const MCI_FORMAT_MSF_S: DWORD = MCI_STRING_OFFSET + 23;
pub const MCI_FORMAT_TMSF_S: DWORD = MCI_STRING_OFFSET + 31;
pub const MCI_RESOURCE_RETURNED: DWORD = 0x0001_0000;
pub const MCI_COLONIZED3_RETURN: DWORD = 0x0002_0000;
pub const MCI_COLONIZED4_RETURN: DWORD = 0x0004_0000;
pub const MCI_INTEGER_RETURNED: DWORD = 0x0008_0000;

pub const MCI_FORMAT_MILLISECONDS: DWORD = 0;
pub const MCI_FORMAT_MSF: DWORD = 2;
pub const MCI_FORMAT_TMSF: DWORD = 10;

pub const MCI_FROM: DWORD = 0x0000_0004;
pub const MCI_TO: DWORD = 0x0000_0008;
pub const MCI_TRACK: DWORD = 0x0000_0010;
pub const MCI_SEEK_TO_START: DWORD = 0x0000_0100;
pub const MCI_SEEK_TO_END: DWORD = 0x0000_0200;

pub const MCI_STATUS_ITEM: DWORD = 0x0000_0100;
pub const MCI_STATUS_START: DWORD = 0x0000_0200;
pub const MCI_STATUS_LENGTH: DWORD = 1;
pub const MCI_STATUS_POSITION: DWORD = 2;
pub const MCI_STATUS_NUMBER_OF_TRACKS: DWORD = 3;
pub const MCI_STATUS_MODE: DWORD = 4;
pub const MCI_STATUS_MEDIA_PRESENT: DWORD = 5;
pub const MCI_STATUS_TIME_FORMAT: DWORD = 6;
pub const MCI_STATUS_READY: DWORD = 7;
pub const MCI_STATUS_CURRENT_TRACK: DWORD = 8;
pub const MCI_CDA_STATUS_TYPE_TRACK: DWORD = 0x0000_4001;
pub const MCI_CDA_TRACK_AUDIO: DWORD = MCI_CD_OFFSET;

pub const MCI_INFO_PRODUCT: DWORD = 0x0000_0100;
pub const MCI_INFO_MEDIA_IDENTITY: DWORD = 0x0000_0800;

pub const MCI_GETDEVCAPS_ITEM: DWORD = 0x0000_0100;
pub const MCI_GETDEVCAPS_CAN_RECORD: DWORD = 1;
pub const MCI_GETDEVCAPS_HAS_AUDIO: DWORD = 2;
pub const MCI_GETDEVCAPS_HAS_VIDEO: DWORD = 3;
pub const MCI_GETDEVCAPS_DEVICE_TYPE: DWORD = 4;
pub const MCI_GETDEVCAPS_USES_FILES: DWORD = 5;
pub const MCI_GETDEVCAPS_COMPOUND_DEVICE: DWORD = 6;
pub const MCI_GETDEVCAPS_CAN_EJECT: DWORD = 7;
pub const MCI_GETDEVCAPS_CAN_PLAY: DWORD = 8;
pub const MCI_GETDEVCAPS_CAN_SAVE: DWORD = 9;

pub const MCI_SET_DOOR_OPEN: DWORD = 0x0000_0100;
pub const MCI_SET_DOOR_CLOSED: DWORD = 0x0000_0200;
pub const MCI_SET_TIME_FORMAT: DWORD = 0x0000_0400;
pub const MCI_SET_AUDIO: DWORD = 0x0000_0800;

pub const MCI_SYSINFO_QUANTITY: DWORD = 0x0000_0100;
pub const MCI_SYSINFO_NAME: DWORD = 0x0000_0400;

const CD_FRAMES_PER_SEC: u64 = 75;
const CD_FRAMES_PER_MIN: u64 = 75 * 60;

#[inline]
pub const fn make_mci_resource(ret: DWORD, res: DWORD) -> DWORD {
    (ret & 0xFFFF) | ((res & 0xFFFF) << 16)
}

#[inline]
pub const fn mci_make_msf(m: u8, s: u8, f: u8) -> DWORD {
    (m as DWORD) | ((s as DWORD) << 8) | ((f as DWORD) << 16)
}

#[inline]
pub const fn mci_make_tmsf(t: u8, m: u8, s: u8, f: u8) -> DWORD {
    (t as DWORD) | ((m as DWORD) << 8) | ((s as DWORD) << 16) | ((f as DWORD) << 24)
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciOpenDriverParmsW {
    pub w_device_id: UINT,
    pub lpstr_params: *mut u16,
    pub w_custom_command_table: UINT,
    pub w_type: UINT,
}
const _: () = assert!(std::mem::size_of::<MciOpenDriverParmsW>() == 20);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciPlayParms {
    pub dw_callback: DWORD_PTR,
    pub dw_from: DWORD,
    pub dw_to: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciPlayParms>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciSeekParms {
    pub dw_callback: DWORD_PTR,
    pub dw_to: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciSeekParms>() == 12);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciStatusParms {
    pub dw_callback: DWORD_PTR,
    pub dw_return: DWORD_PTR,
    pub dw_item: DWORD,
    pub dw_track: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciStatusParms>() == 24);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciInfoParmsW {
    pub dw_callback: DWORD_PTR,
    pub lpstr_return: *mut u16,
    pub dw_ret_size: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciInfoParmsW>() == 20);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciGetDevCapsParms {
    pub dw_callback: DWORD_PTR,
    pub dw_return: DWORD,
    pub dw_item: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciGetDevCapsParms>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciSetParms {
    pub dw_callback: DWORD_PTR,
    pub dw_time_format: DWORD,
    pub dw_audio: DWORD,
}
const _: () = assert!(std::mem::size_of::<MciSetParms>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MciSysInfoParmsW {
    pub dw_callback: DWORD_PTR,
    pub lpstr_return: *mut u16,
    pub dw_ret_size: DWORD,
    pub dw_number: DWORD,
    pub w_device_type: UINT,
}
const _: () = assert!(std::mem::size_of::<MciSysInfoParmsW>() == 28);

// ============================================================================
// Device State & Time Conversion
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum CdaMode {
    Stopped,
    Playing,
    Paused,
    DoorOpen,
}

struct CdaDevice {
    device_id: UINT,
    mode: CdaMode,
    time_format: DWORD,
    track_count: u32,
    track_len_ms: u64,
    position_ms: u64,
    end_ms: u64,
    play_started: Option<Instant>,
}

impl CdaDevice {
    fn new(device_id: UINT) -> Self {
        Self {
            device_id,
            mode: CdaMode::Stopped,
            time_format: MCI_FORMAT_MSF,
            track_count: 1,
            track_len_ms: 180_000, // 3:00 virtual track length
            position_ms: 0,
            end_ms: 180_000,
            play_started: None,
        }
    }

    fn total_len_ms(&self) -> u64 {
        self.track_len_ms.saturating_mul(self.track_count as u64)
    }

    fn current_pos_ms(&mut self) -> u64 {
        if self.mode == CdaMode::Playing {
            if let Some(t0) = self.play_started {
                let elapsed = t0.elapsed().as_millis() as u64;
                let pos = self.position_ms.saturating_add(elapsed);
                if pos >= self.end_ms {
                    self.position_ms = self.end_ms;
                    self.mode = CdaMode::Stopped;
                    self.play_started = None;
                } else {
                    return pos;
                }
            }
        }
        self.position_ms
    }

    fn time_to_ms(&self, val: DWORD) -> u64 {
        match self.time_format {
            MCI_FORMAT_MILLISECONDS => val as u64,
            MCI_FORMAT_MSF => {
                let m = (val & 0xFF) as u64;
                let s = ((val >> 8) & 0xFF) as u64;
                let f = ((val >> 16) & 0xFF) as u64;
                let frames = m * CD_FRAMES_PER_MIN + s * CD_FRAMES_PER_SEC + f;
                frames * 1000 / CD_FRAMES_PER_SEC
            }
            MCI_FORMAT_TMSF => {
                let t = ((val & 0xFF) as u64).saturating_sub(1);
                let m = ((val >> 8) & 0xFF) as u64;
                let s = ((val >> 16) & 0xFF) as u64;
                let f = ((val >> 24) & 0xFF) as u64;
                let frames = m * CD_FRAMES_PER_MIN + s * CD_FRAMES_PER_SEC + f;
                t * self.track_len_ms + frames * 1000 / CD_FRAMES_PER_SEC
            }
            _ => val as u64,
        }
    }

    fn ms_to_time(&self, ms: u64, is_length: bool) -> (DWORD, DWORD) {
        match self.time_format {
            MCI_FORMAT_MILLISECONDS => (ms.min(u32::MAX as u64) as DWORD, 0),
            MCI_FORMAT_MSF => {
                let frames = ms * CD_FRAMES_PER_SEC / 1000;
                let m = (frames / CD_FRAMES_PER_MIN).min(255) as u8;
                let s = ((frames % CD_FRAMES_PER_MIN) / CD_FRAMES_PER_SEC) as u8;
                let f = (frames % CD_FRAMES_PER_SEC) as u8;
                (mci_make_msf(m, s, f), MCI_COLONIZED3_RETURN)
            }
            MCI_FORMAT_TMSF => {
                if is_length {
                    let frames = ms * CD_FRAMES_PER_SEC / 1000;
                    let m = (frames / CD_FRAMES_PER_MIN).min(255) as u8;
                    let s = ((frames % CD_FRAMES_PER_MIN) / CD_FRAMES_PER_SEC) as u8;
                    let f = (frames % CD_FRAMES_PER_SEC) as u8;
                    (mci_make_msf(m, s, f), MCI_COLONIZED3_RETURN)
                } else {
                    let track = ((ms / self.track_len_ms.max(1)) + 1).min(99) as u8;
                    let rel_ms = ms % self.track_len_ms.max(1);
                    let frames = rel_ms * CD_FRAMES_PER_SEC / 1000;
                    let m = (frames / CD_FRAMES_PER_MIN).min(255) as u8;
                    let s = ((frames % CD_FRAMES_PER_MIN) / CD_FRAMES_PER_SEC) as u8;
                    let f = (frames % CD_FRAMES_PER_SEC) as u8;
                    (mci_make_tmsf(track, m, s, f), MCI_COLONIZED4_RETURN)
                }
            }
            _ => (ms as DWORD, 0),
        }
    }
}

static NEXT_DEV_HANDLE: AtomicUsize = AtomicUsize::new(0x4344_0001);

fn devices() -> &'static Mutex<HashMap<usize, CdaDevice>> {
    static MAP: OnceLock<Mutex<HashMap<usize, CdaDevice>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn write_wide_mci_str(dst: *mut u16, cap_chars: DWORD, text: &str) -> DWORD {
    if dst.is_null() || cap_chars == 0 {
        return MCIERR_PARAM_OVERFLOW;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let copy_n = wide.len().min((cap_chars as usize).saturating_sub(1));
    if copy_n > 0 {
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dst as *mut u8, copy_n * 2);
    }
    std::ptr::write_unaligned(dst.add(copy_n), 0u16);
    MMSYSERR_NOERROR
}

// ============================================================================
// DriverProc Export (mcicda.dll)
// ============================================================================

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
            let mut dev_id: UINT = 0;
            if !modp.is_null() {
                let mut p = std::ptr::read_unaligned(modp);
                dev_id = p.w_device_id;
                p.w_custom_command_table = MCI_NO_COMMAND_TABLE;
                p.w_type = MCI_DEVTYPE_CD_AUDIO;
                std::ptr::write_unaligned(modp, p);
            }
            let handle = NEXT_DEV_HANDLE.fetch_add(1, Ordering::Relaxed);
            devices()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(handle, CdaDevice::new(dev_id));
            return handle as LONG_PTR;
        }
        DRV_CLOSE => {
            devices().lock().unwrap_or_else(|e| e.into_inner()).remove(&dw_dev_id);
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
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                dev.mode = CdaMode::Stopped;
                dev.position_ms = 0;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_CLOSE_DRIVER => {
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                dev.mode = CdaMode::Stopped;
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
                    MCI_GETDEVCAPS_CAN_RECORD | MCI_GETDEVCAPS_HAS_VIDEO | MCI_GETDEVCAPS_USES_FILES
                    | MCI_GETDEVCAPS_COMPOUND_DEVICE | MCI_GETDEVCAPS_CAN_SAVE => {
                        p.dw_return = make_mci_resource(0, MCI_FALSE_RES);
                    }
                    MCI_GETDEVCAPS_HAS_AUDIO | MCI_GETDEVCAPS_CAN_EJECT | MCI_GETDEVCAPS_CAN_PLAY => {
                        p.dw_return = make_mci_resource(1, MCI_TRUE_RES);
                    }
                    MCI_GETDEVCAPS_DEVICE_TYPE => {
                        p.dw_return = make_mci_resource(MCI_DEVTYPE_CD_AUDIO, MCI_DEVTYPE_CD_AUDIO);
                    }
                    _ => {
                        ret = MCIERR_UNRECOGNIZED_KEYWORD;
                    }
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
                    write_wide_mci_str(p.lpstr_return, p.dw_ret_size, "CD Audio")
                } else if (flags & MCI_INFO_MEDIA_IDENTITY) != 0 {
                    write_wide_mci_str(p.lpstr_return, p.dw_ret_size, "00000001")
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
                let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = map.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
                };
                let mut ret = MMSYSERR_NOERROR;
                match p.dw_item {
                    MCI_STATUS_MODE => {
                        let _ = dev.current_pos_ms();
                        let m = match dev.mode {
                            CdaMode::Stopped => MCI_MODE_STOP,
                            CdaMode::Playing => MCI_MODE_PLAY,
                            CdaMode::Paused => MCI_MODE_PAUSE,
                            CdaMode::DoorOpen => MCI_MODE_OPEN,
                        };
                        p.dw_return = make_mci_resource(m, m) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_STATUS_READY => {
                        let ready = dev.mode != CdaMode::DoorOpen;
                        p.dw_return = make_mci_resource(
                            u32::from(ready),
                            if ready { MCI_TRUE_RES } else { MCI_FALSE_RES },
                        ) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_STATUS_MEDIA_PRESENT => {
                        let present = dev.mode != CdaMode::DoorOpen;
                        p.dw_return = make_mci_resource(
                            u32::from(present),
                            if present { MCI_TRUE_RES } else { MCI_FALSE_RES },
                        ) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_STATUS_TIME_FORMAT => {
                        let res_id = match dev.time_format {
                            MCI_FORMAT_MILLISECONDS => MCI_FORMAT_MILLISECONDS_S,
                            MCI_FORMAT_MSF => MCI_FORMAT_MSF_S,
                            MCI_FORMAT_TMSF => MCI_FORMAT_TMSF_S,
                            _ => MCI_FORMAT_MSF_S,
                        };
                        p.dw_return = make_mci_resource(dev.time_format, res_id) as DWORD_PTR;
                        ret = MCI_RESOURCE_RETURNED;
                    }
                    MCI_STATUS_NUMBER_OF_TRACKS => {
                        p.dw_return = dev.track_count as DWORD_PTR;
                    }
                    MCI_STATUS_CURRENT_TRACK => {
                        let pos = dev.current_pos_ms();
                        let trk = ((pos / dev.track_len_ms.max(1)) + 1).min(dev.track_count as u64);
                        p.dw_return = trk as DWORD_PTR;
                    }
                    MCI_STATUS_LENGTH => {
                        let len = if (flags & MCI_TRACK) != 0 {
                            if p.dw_track == 0 || p.dw_track > dev.track_count {
                                return MCIERR_OUTOFRANGE as LONG_PTR;
                            }
                            dev.track_len_ms
                        } else {
                            dev.total_len_ms()
                        };
                        let (val, extra) = dev.ms_to_time(len, true);
                        p.dw_return = val as DWORD_PTR;
                        ret = extra;
                    }
                    MCI_STATUS_POSITION => {
                        let pos = if (flags & MCI_STATUS_START) != 0 {
                            0
                        } else if (flags & MCI_TRACK) != 0 {
                            if p.dw_track == 0 || p.dw_track > dev.track_count {
                                return MCIERR_OUTOFRANGE as LONG_PTR;
                            }
                            (p.dw_track as u64 - 1) * dev.track_len_ms
                        } else {
                            dev.current_pos_ms()
                        };
                        let (val, extra) = dev.ms_to_time(pos, false);
                        p.dw_return = val as DWORD_PTR;
                        ret = extra;
                    }
                    MCI_CDA_STATUS_TYPE_TRACK => {
                        if (flags & MCI_TRACK) == 0 || p.dw_track == 0 || p.dw_track > dev.track_count {
                            ret = MCIERR_OUTOFRANGE;
                        } else {
                            p.dw_return = make_mci_resource(MCI_CDA_TRACK_AUDIO, MCI_CDA_TRACK_AUDIO) as DWORD_PTR;
                            ret = MCI_RESOURCE_RETURNED;
                        }
                    }
                    _ => ret = MCIERR_UNSUPPORTED_FUNCTION,
                }
                std::ptr::write_unaligned(parms, p);
                ret
            }
        }
        MCI_SET => {
            let parms = dw_param2 as *const MciSetParms;
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            if (flags & MCI_SET_DOOR_OPEN) != 0 {
                dev.mode = CdaMode::DoorOpen;
                dev.play_started = None;
            }
            if (flags & MCI_SET_DOOR_CLOSED) != 0 && dev.mode == CdaMode::DoorOpen {
                dev.mode = CdaMode::Stopped;
            }
            if (flags & MCI_SET_TIME_FORMAT) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                let dw_time_format = std::ptr::read_unaligned(
                    (parms as *const u8).add(std::mem::offset_of!(MciSetParms, dw_time_format))
                        as *const DWORD,
                );
                match dw_time_format {
                    MCI_FORMAT_MILLISECONDS | MCI_FORMAT_MSF | MCI_FORMAT_TMSF => {
                        dev.time_format = dw_time_format;
                    }
                    _ => return MCIERR_BAD_TIME_FORMAT as LONG_PTR,
                }
            }
            if (flags & MCI_SET_AUDIO) != 0 && parms.is_null() {
                return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
            }
            MMSYSERR_NOERROR
        }
        MCI_PLAY => {
            let parms = dw_param2 as *const MciPlayParms;
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            let total = dev.total_len_ms();
            let mut start = dev.current_pos_ms();
            let mut end = total;
            if (flags & (MCI_FROM | MCI_TO)) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                let base = parms as *const u8;
                if (flags & MCI_FROM) != 0 {
                    let dw_from = std::ptr::read_unaligned(
                        base.add(std::mem::offset_of!(MciPlayParms, dw_from)) as *const DWORD,
                    );
                    start = dev.time_to_ms(dw_from).min(total);
                }
                if (flags & MCI_TO) != 0 {
                    let dw_to = std::ptr::read_unaligned(
                        base.add(std::mem::offset_of!(MciPlayParms, dw_to)) as *const DWORD,
                    );
                    end = dev.time_to_ms(dw_to).min(total);
                }
            }
            if start > end {
                MCIERR_OUTOFRANGE
            } else {
                dev.position_ms = start;
                dev.end_ms = end;
                dev.mode = CdaMode::Playing;
                dev.play_started = Some(Instant::now());
                MMSYSERR_NOERROR
            }
        }
        MCI_STOP => {
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                let pos = dev.current_pos_ms();
                dev.position_ms = pos;
                dev.mode = CdaMode::Stopped;
                dev.play_started = None;
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_PAUSE => {
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                let pos = dev.current_pos_ms();
                dev.position_ms = pos;
                if dev.mode == CdaMode::Playing {
                    dev.mode = CdaMode::Paused;
                    dev.play_started = None;
                }
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_RESUME => {
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dev) = map.get_mut(&dw_dev_id) {
                if dev.mode == CdaMode::Paused {
                    dev.mode = CdaMode::Playing;
                    dev.play_started = Some(Instant::now());
                }
                MMSYSERR_NOERROR
            } else {
                MCIERR_INVALID_DEVICE_ID
            }
        }
        MCI_SEEK => {
            let parms = dw_param2 as *const MciSeekParms;
            let mut map = devices().lock().unwrap_or_else(|e| e.into_inner());
            let Some(dev) = map.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID as LONG_PTR;
            };
            let total = dev.total_len_ms();
            if (flags & MCI_SEEK_TO_START) != 0 {
                dev.position_ms = 0;
            } else if (flags & MCI_SEEK_TO_END) != 0 {
                dev.position_ms = total;
            } else if (flags & MCI_TO) != 0 {
                if parms.is_null() {
                    return MCIERR_NULL_PARAMETER_BLOCK as LONG_PTR;
                }
                let p = std::ptr::read_unaligned(parms);
                dev.position_ms = dev.time_to_ms(p.dw_to).min(total);
            }
            dev.mode = CdaMode::Stopped;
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
                    write_wide_mci_str(p.lpstr_return, p.dw_ret_size, "cdaudio")
                } else {
                    MCIERR_MISSING_PARAMETER
                }
            }
        }
        MCI_RECORD | MCI_LOAD | MCI_SAVE => MCIERR_UNSUPPORTED_FUNCTION,
        _ => {
            let _ = devices().lock().unwrap_or_else(|e| e.into_inner()).get(&dw_dev_id).map(|d| d.device_id);
            MCIERR_UNRECOGNIZED_COMMAND
        }
    };

    res as LONG_PTR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcicda_driver_lifecycle_caps_status_and_playback() {
        unsafe {
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_LOAD, 0, 0), DRVCNF_OK);
            let mut open_drv = MciOpenDriverParmsW {
                w_device_id: 1,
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
            assert_eq!(wtype, MCI_DEVTYPE_CD_AUDIO);

            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_OPEN_DRIVER, 0, 0), 0);

            let mut caps = MciGetDevCapsParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_GETDEVCAPS_CAN_PLAY,
            };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_GETDEVCAPS, MCI_GETDEVCAPS_ITEM as LONG_PTR, (&mut caps as *mut MciGetDevCapsParms) as LONG_PTR),
                MCI_RESOURCE_RETURNED as LONG_PTR
            );
            let cap_ret = caps.dw_return;
            assert_eq!(cap_ret & 0xFFFF, 1);

            let set_ms = MciSetParms { dw_callback: 0, dw_time_format: MCI_FORMAT_MILLISECONDS, dw_audio: 0 };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_SET, MCI_SET_TIME_FORMAT as LONG_PTR, (&set_ms as *const MciSetParms) as LONG_PTR),
                0
            );

            let play = MciPlayParms { dw_callback: 0, dw_from: 1000, dw_to: 5000 };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_PLAY, (MCI_FROM | MCI_TO) as LONG_PTR, (&play as *const MciPlayParms) as LONG_PTR),
                0
            );

            let mut status = MciStatusParms { dw_callback: 0, dw_return: 0, dw_item: MCI_STATUS_MODE, dw_track: 0 };
            assert_eq!(
                DriverProc(h, std::ptr::null_mut(), MCI_STATUS, MCI_STATUS_ITEM as LONG_PTR, (&mut status as *mut MciStatusParms) as LONG_PTR),
                MCI_RESOURCE_RETURNED as LONG_PTR
            );
            let st_ret = status.dw_return;
            assert_eq!((st_ret as DWORD) & 0xFFFF, MCI_MODE_PLAY);

            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_PAUSE, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_RESUME, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_STOP, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(h, std::ptr::null_mut(), DRV_CLOSE, 0, 0), DRVCNF_OK);
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_FREE, 0, 0), DRVCNF_OK);
        }
    }
}
