// Ported from Wine 11.23 dlls/mciavi32/ (LGPL-2.1-or-later)
//! `mciavi32.dll`: MCI AVI digital video driver (`DriverProc`).
//!
//! Handles `DRV_*` driver lifecycle messages and full `MCI_*` digital video
//! commands (`MCI_OPEN_DRIVER`, `MCI_CLOSE_DRIVER`, `MCI_PLAY`, `MCI_STOP`,
//! `MCI_PAUSE`, `MCI_RESUME`, `MCI_SEEK`, `MCI_STEP`, `MCI_SET`, `MCI_STATUS`,
//! `MCI_GETDEVCAPS`, `MCI_INFO`, `MCI_WHERE`, `MCI_PUT`, `MCI_WINDOW`, `MCI_LOAD`,
//! `MCI_CUE`, `MCI_REALIZE`, `MCI_UPDATE`, `MCI_BREAK`, `MCI_SETAUDIO`,
//! `MCI_SETVIDEO`, `MCI_SIGNAL`, `MCI_CONFIGURE`) with RIFF/AVI file probing.

use crate::misc::quartz::abi::{probe_media_file, write_wide_z};
use crate::strings::from_wide;
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// DRV_* & MCI_* Constants (mmsystem.h / mmddk.h / digitalv.h)
// ---------------------------------------------------------------------------

pub(crate) const DRV_LOAD: u32 = 0x0001;
pub(crate) const DRV_ENABLE: u32 = 0x0002;
pub(crate) const DRV_OPEN: u32 = 0x0003;
pub(crate) const DRV_CLOSE: u32 = 0x0004;
pub(crate) const DRV_DISABLE: u32 = 0x0005;
pub(crate) const DRV_FREE: u32 = 0x0006;
pub(crate) const DRV_CONFIGURE: u32 = 0x0007;
pub(crate) const DRV_QUERYCONFIGURE: u32 = 0x0008;
pub(crate) const DRV_INSTALL: u32 = 0x0009;
pub(crate) const DRV_REMOVE: u32 = 0x000A;
pub(crate) const DRVCNF_RESTART: isize = 0x0002;

pub(crate) const MCI_OPEN_DRIVER: u32 = 0x0801;
pub(crate) const MCI_CLOSE_DRIVER: u32 = 0x0802;
pub(crate) const MCI_PLAY: u32 = 0x0806;
pub(crate) const MCI_SEEK: u32 = 0x0807;
pub(crate) const MCI_STOP: u32 = 0x0808;
pub(crate) const MCI_PAUSE: u32 = 0x0809;
pub(crate) const MCI_INFO: u32 = 0x080A;
pub(crate) const MCI_GETDEVCAPS: u32 = 0x080B;
pub(crate) const MCI_SET: u32 = 0x080D;
pub(crate) const MCI_STEP: u32 = 0x080E;
pub(crate) const MCI_RECORD: u32 = 0x080F;
pub(crate) const MCI_BREAK: u32 = 0x0811;
pub(crate) const MCI_SAVE: u32 = 0x0813;
pub(crate) const MCI_STATUS: u32 = 0x0814;
pub(crate) const MCI_CUE: u32 = 0x0830;
pub(crate) const MCI_REALIZE: u32 = 0x0840;
pub(crate) const MCI_WINDOW: u32 = 0x0841;
pub(crate) const MCI_PUT: u32 = 0x0842;
pub(crate) const MCI_WHERE: u32 = 0x0843;
pub(crate) const MCI_FREEZE: u32 = 0x0844;
pub(crate) const MCI_UNFREEZE: u32 = 0x0845;
pub(crate) const MCI_LOAD: u32 = 0x0850;
pub(crate) const MCI_CUT: u32 = 0x0851;
pub(crate) const MCI_COPY: u32 = 0x0852;
pub(crate) const MCI_PASTE: u32 = 0x0853;
pub(crate) const MCI_UPDATE: u32 = 0x0854;
pub(crate) const MCI_RESUME: u32 = 0x0855;
pub(crate) const MCI_DELETE: u32 = 0x0856;
pub(crate) const MCI_CAPTURE: u32 = 0x0870;
pub(crate) const MCI_MONITOR: u32 = 0x0871;
pub(crate) const MCI_RESERVE: u32 = 0x0872;
pub(crate) const MCI_SETAUDIO: u32 = 0x0873;
pub(crate) const MCI_SIGNAL: u32 = 0x0875;
pub(crate) const MCI_SETVIDEO: u32 = 0x0876;
pub(crate) const MCI_QUALITY: u32 = 0x0877;
pub(crate) const MCI_LIST: u32 = 0x0878;
pub(crate) const MCI_UNDO: u32 = 0x0879;
pub(crate) const MCI_CONFIGURE: u32 = 0x087A;
pub(crate) const MCI_RESTORE: u32 = 0x087B;

pub(crate) const MCIERR_BASE: isize = 256;
pub(crate) const MCIERR_INVALID_DEVICE_ID: isize = MCIERR_BASE + 1;
pub(crate) const MCIERR_UNRECOGNIZED_COMMAND: isize = MCIERR_BASE + 5;
pub(crate) const MCIERR_UNSUPPORTED_FUNCTION: isize = MCIERR_BASE + 18;
pub(crate) const MCIERR_FILE_NOT_FOUND: isize = MCIERR_BASE + 19;
pub(crate) const MCIERR_BAD_TIME_FORMAT: isize = MCIERR_BASE + 37;
pub(crate) const MCIERR_NULL_PARAMETER_BLOCK: isize = MCIERR_BASE + 41;

pub(crate) const MCI_FROM: u32 = 0x0000_0004;
pub(crate) const MCI_TO: u32 = 0x0000_0008;
pub(crate) const MCI_TEST: u32 = 0x0000_0020;
pub(crate) const MCI_OPEN_ELEMENT: u32 = 0x0000_0200;
pub(crate) const MCI_SEEK_TO_START: u32 = 0x0000_0100;
pub(crate) const MCI_SEEK_TO_END: u32 = 0x0000_0200;
pub(crate) const MCI_SET_TIME_FORMAT: u32 = 0x0000_0400;
pub(crate) const MCI_SET_AUDIO: u32 = 0x0000_0800;
pub(crate) const MCI_SET_VIDEO: u32 = 0x0000_1000;
pub(crate) const MCI_SET_ON: u32 = 0x0000_2000;
pub(crate) const MCI_SET_OFF: u32 = 0x0000_4000;

pub(crate) const MCI_STATUS_ITEM: u32 = 0x0000_0100;
pub(crate) const MCI_STATUS_LENGTH: u32 = 0x0000_0001;
pub(crate) const MCI_STATUS_POSITION: u32 = 0x0000_0002;
pub(crate) const MCI_STATUS_MODE: u32 = 0x0000_0004;
pub(crate) const MCI_STATUS_MEDIA_PRESENT: u32 = 0x0000_0005;
pub(crate) const MCI_STATUS_TIME_FORMAT: u32 = 0x0000_0006;
pub(crate) const MCI_STATUS_READY: u32 = 0x0000_0007;
pub(crate) const MCI_DGV_STATUS_HWND: u32 = 0x0000_4001;
pub(crate) const MCI_DGV_STATUS_FRAME_RATE: u32 = 0x0000_400E;
pub(crate) const MCI_DGV_STATUS_AUDIO: u32 = 0x0000_4014;
pub(crate) const MCI_DGV_STATUS_WINDOW_VISIBLE: u32 = 0x0000_4021;

pub(crate) const MCI_GETDEVCAPS_CAN_RECORD: u32 = 0x0000_0001;
pub(crate) const MCI_GETDEVCAPS_HAS_AUDIO: u32 = 0x0000_0002;
pub(crate) const MCI_GETDEVCAPS_HAS_VIDEO: u32 = 0x0000_0003;
pub(crate) const MCI_GETDEVCAPS_DEVICE_TYPE: u32 = 0x0000_0004;
pub(crate) const MCI_GETDEVCAPS_USES_FILES: u32 = 0x0000_0005;
pub(crate) const MCI_GETDEVCAPS_COMPOUND_DEVICE: u32 = 0x0000_0006;
pub(crate) const MCI_GETDEVCAPS_CAN_EJECT: u32 = 0x0000_0007;
pub(crate) const MCI_GETDEVCAPS_CAN_PLAY: u32 = 0x0000_0008;
pub(crate) const MCI_GETDEVCAPS_CAN_SAVE: u32 = 0x0000_0009;

pub(crate) const MCI_INFO_PRODUCT: u32 = 0x0000_0100;
pub(crate) const MCI_INFO_FILE: u32 = 0x0000_0200;
pub(crate) const MCI_DGV_INFO_TEXT: u32 = 0x0001_0000;

pub(crate) const MCI_DGV_WHERE_SOURCE: u32 = 0x0002_0000;
pub(crate) const MCI_DGV_WHERE_DESTINATION: u32 = 0x0004_0000;
pub(crate) const MCI_DGV_PUT_SOURCE: u32 = 0x0002_0000;
pub(crate) const MCI_DGV_PUT_DESTINATION: u32 = 0x0004_0000;
pub(crate) const MCI_DGV_WINDOW_HWND: u32 = 0x0001_0000;
pub(crate) const MCI_DGV_WINDOW_STATE: u32 = 0x0004_0000;
pub(crate) const MCI_DGV_WINDOW_TEXT: u32 = 0x0008_0000;
pub(crate) const MCI_DGV_STEP_REVERSE: u32 = 0x0001_0000;
pub(crate) const MCI_DGV_STEP_FRAMES: u32 = 0x0002_0000;

pub(crate) const MCI_STRING_OFFSET: u32 = 512;
pub(crate) const MCI_DEVTYPE_DIGITAL_VIDEO: u32 = MCI_STRING_OFFSET + 8;
pub(crate) const MCI_MODE_STOP: u32 = MCI_STRING_OFFSET + 13;
pub(crate) const MCI_MODE_PLAY: u32 = MCI_STRING_OFFSET + 14;
pub(crate) const MCI_MODE_PAUSE: u32 = MCI_STRING_OFFSET + 17;
pub(crate) const MCI_FORMAT_MILLISECONDS: u32 = 0;
pub(crate) const MCI_FORMAT_FRAMES: u32 = 3;
pub(crate) const MCI_FORMAT_MILLISECONDS_S: u32 = MCI_STRING_OFFSET + 21;
pub(crate) const MCI_FORMAT_FRAMES_S: u32 = MCI_STRING_OFFSET + 24;
pub(crate) const MCI_TRUE_RES: u32 = MCI_STRING_OFFSET + 9;
pub(crate) const MCI_FALSE_RES: u32 = MCI_STRING_OFFSET + 10;

pub(crate) const MCI_RESOURCE_RETURNED: isize = 0x0001_0000;
pub(crate) const MCI_INTEGER_RETURNED: isize = 0x0008_0000;

#[inline]
pub(crate) fn make_mci_resource(val: u32, res: u32) -> usize {
    ((val & 0xFFFF) | ((res & 0xFFFF) << 16)) as usize
}

// ---------------------------------------------------------------------------
// Packed MCI Parameter Structs (`#pragma pack(push, 1)` in mmsystem.h/mmddk.h/digitalv.h)
// ---------------------------------------------------------------------------

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciOpenDriverParmsW {
    pub w_device_id: u32,
    pub lpstr_params: *mut u16,
    pub w_custom_command_table: u32,
    pub w_type: u32,
}
const _: () = assert!(std::mem::size_of::<MciOpenDriverParmsW>() == 20);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciDgvOpenParmsW {
    pub dw_callback: usize,
    pub w_device_id: u32,
    pub lpstr_device_type: *const u16,
    pub lpstr_element_name: *const u16,
    pub lpstr_alias: *const u16,
    pub dw_style: u32,
    pub h_wnd_parent: usize,
}
const _: () = assert!(std::mem::size_of::<MciDgvOpenParmsW>() == 48);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciPlayParms {
    pub dw_callback: usize,
    pub dw_from: u32,
    pub dw_to: u32,
}
const _: () = assert!(std::mem::size_of::<MciPlayParms>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciSeekParms {
    pub dw_callback: usize,
    pub dw_to: u32,
}
const _: () = assert!(std::mem::size_of::<MciSeekParms>() == 12);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciStatusParms {
    pub dw_callback: usize,
    pub dw_return: usize,
    pub dw_item: u32,
    pub dw_track: u32,
}
const _: () = assert!(std::mem::size_of::<MciStatusParms>() == 24);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciGetDevCapsParms {
    pub dw_callback: usize,
    pub dw_return: u32,
    pub dw_item: u32,
}
const _: () = assert!(std::mem::size_of::<MciGetDevCapsParms>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciInfoParmsW {
    pub dw_callback: usize,
    pub lpstr_return: *mut u16,
    pub dw_ret_size: u32,
}
const _: () = assert!(std::mem::size_of::<MciInfoParmsW>() == 20);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciSetParms {
    pub dw_callback: usize,
    pub dw_time_format: u32,
    pub dw_audio: u32,
}
const _: () = assert!(std::mem::size_of::<MciSetParms>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciDgvRectParms {
    pub dw_callback: usize,
    pub rc: [i32; 4],
}
const _: () = assert!(std::mem::size_of::<MciDgvRectParms>() == 24);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciDgvWindowParmsW {
    pub dw_callback: usize,
    pub h_wnd: usize,
    pub n_cmd_show: u32,
    pub lpstr_text: *const u16,
}
const _: () = assert!(std::mem::size_of::<MciDgvWindowParmsW>() == 28);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct MciDgvStepParms {
    pub dw_callback: usize,
    pub dw_frames: u32,
}
const _: () = assert!(std::mem::size_of::<MciDgvStepParms>() == 12);

// ---------------------------------------------------------------------------
// MCIAVI Device State Table
// ---------------------------------------------------------------------------

struct MciAviDev {
    file_name: String,
    caption: String,
    mode: u32,
    time_format: u32,
    total_frames: u32,
    microsec_per_frame: u32,
    current_frame: u32,
    has_audio: bool,
    audio_on: bool,
    video_on: bool,
    hwnd: usize,
    visible: bool,
    src_rect: [i32; 4],
    dst_rect: [i32; 4],
}

impl Default for MciAviDev {
    fn default() -> Self {
        Self {
            file_name: String::new(),
            caption: String::from("AVI Video"),
            mode: MCI_MODE_STOP,
            time_format: MCI_FORMAT_FRAMES,
            total_frames: 0,
            microsec_per_frame: 33_333,
            current_frame: 0,
            has_audio: false,
            audio_on: true,
            video_on: true,
            hwnd: 0,
            visible: true,
            src_rect: [0, 0, 0, 0],
            dst_rect: [0, 0, 0, 0],
        }
    }
}

impl MciAviDev {
    fn frames_to_cur_format(&self, frames: u32) -> u32 {
        if self.time_format == MCI_FORMAT_MILLISECONDS {
            ((frames as u64 * self.microsec_per_frame as u64) / 1000) as u32
        } else {
            frames
        }
    }

    fn cur_format_to_frames(&self, val: u32) -> u32 {
        if self.time_format == MCI_FORMAT_MILLISECONDS && self.microsec_per_frame > 0 {
            ((val as u64 * 1000) / self.microsec_per_frame as u64) as u32
        } else {
            val
        }
    }

    fn load_file(&mut self, win_path: &str) -> Result<(), isize> {
        let Some(host_path) = crate::path::to_host(win_path) else {
            return Err(MCIERR_FILE_NOT_FOUND);
        };
        if !host_path.is_file() {
            return Err(MCIERR_FILE_NOT_FOUND);
        }
        self.file_name = win_path.to_string();
        if let Some(probe) = probe_media_file(&host_path) {
            self.total_frames = probe.total_frames;
            if probe.microsec_per_frame > 0 {
                self.microsec_per_frame = probe.microsec_per_frame;
            }
            self.has_audio = probe.has_audio;
            if probe.width > 0 && probe.height > 0 {
                self.src_rect = [0, 0, probe.width, probe.height];
                self.dst_rect = [0, 0, probe.width, probe.height];
            }
        }
        self.current_frame = 0;
        self.mode = MCI_MODE_STOP;
        Ok(())
    }
}

static NEXT_AVI_ID: AtomicUsize = AtomicUsize::new(1);
static AVI_DEVS: LazyLock<Mutex<HashMap<usize, MciAviDev>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub unsafe extern "win64" fn DriverProc(
    dw_dev_id: usize,
    _h_driv: HANDLE,
    w_msg: u32,
    dw_param1: isize,
    dw_param2: isize,
) -> isize {
    match w_msg {
        DRV_LOAD | DRV_FREE | DRV_ENABLE | DRV_DISABLE | DRV_QUERYCONFIGURE => return 1,
        DRV_CONFIGURE => return 0,
        DRV_INSTALL | DRV_REMOVE => return DRVCNF_RESTART,
        DRV_OPEN => {
            if dw_param2 == 0 {
                return 0xFFFF_FFFFu32 as usize as isize;
            }
            let mut open = std::ptr::read_unaligned(dw_param2 as *const MciOpenDriverParmsW);
            let id = if open.w_device_id != 0 {
                open.w_device_id as usize
            } else {
                NEXT_AVI_ID.fetch_add(1, Ordering::Relaxed)
            };
            open.w_type = MCI_DEVTYPE_DIGITAL_VIDEO;
            open.w_custom_command_table = 0xFFFF;
            std::ptr::write_unaligned(dw_param2 as *mut MciOpenDriverParmsW, open);
            AVI_DEVS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, MciAviDev::default());
            return id as isize;
        }
        DRV_CLOSE => {
            AVI_DEVS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&dw_dev_id);
            return 1;
        }
        _ => {}
    }

    if dw_dev_id == 0xFFFF_FFFF {
        return 1;
    }

    let flags = dw_param1 as u32;
    let mut devs = AVI_DEVS.lock().unwrap_or_else(|e| e.into_inner());

    match w_msg {
        MCI_OPEN_DRIVER => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let dev = devs.entry(dw_dev_id).or_default();
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            let p = std::ptr::read_unaligned(dw_param2 as *const MciDgvOpenParmsW);
            if (flags & MCI_OPEN_ELEMENT) != 0 && !p.lpstr_element_name.is_null() {
                let win_path = from_wide(p.lpstr_element_name);
                if let Err(err) = dev.load_file(&win_path) {
                    return err;
                }
            }
            0
        }
        MCI_CLOSE_DRIVER => {
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            devs.remove(&dw_dev_id);
            0
        }
        MCI_PLAY => {
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            if dw_param2 != 0 && (flags & MCI_FROM) != 0 {
                let p = std::ptr::read_unaligned(dw_param2 as *const MciPlayParms);
                dev.current_frame = dev.cur_format_to_frames(p.dw_from).min(dev.total_frames);
            }
            dev.mode = MCI_MODE_PLAY;
            0
        }
        MCI_STOP => {
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 {
                dev.mode = MCI_MODE_STOP;
            }
            0
        }
        MCI_PAUSE => {
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 {
                dev.mode = MCI_MODE_PAUSE;
            }
            0
        }
        MCI_RESUME => {
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 && dev.mode == MCI_MODE_PAUSE {
                dev.mode = MCI_MODE_PLAY;
            }
            0
        }
        MCI_SEEK => {
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            if (flags & MCI_SEEK_TO_START) != 0 {
                dev.current_frame = 0;
            } else if (flags & MCI_SEEK_TO_END) != 0 {
                dev.current_frame = dev.total_frames;
            } else if (flags & MCI_TO) != 0 && dw_param2 != 0 {
                let p = std::ptr::read_unaligned(dw_param2 as *const MciSeekParms);
                dev.current_frame = dev.cur_format_to_frames(p.dw_to).min(dev.total_frames);
            }
            dev.mode = MCI_MODE_STOP;
            0
        }
        MCI_STEP => {
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            let delta = if (flags & MCI_DGV_STEP_FRAMES) != 0 && dw_param2 != 0 {
                std::ptr::read_unaligned(dw_param2 as *const MciDgvStepParms).dw_frames
            } else {
                1
            };
            if (flags & MCI_DGV_STEP_REVERSE) != 0 {
                dev.current_frame = dev.current_frame.saturating_sub(delta);
            } else {
                dev.current_frame = dev.current_frame.saturating_add(delta).min(dev.total_frames);
            }
            0
        }
        MCI_SET => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let p = std::ptr::read_unaligned(dw_param2 as *const MciSetParms);
            if (flags & MCI_SET_TIME_FORMAT) != 0 {
                match p.dw_time_format {
                    MCI_FORMAT_MILLISECONDS | MCI_FORMAT_FRAMES => {
                        if (flags & MCI_TEST) == 0 {
                            dev.time_format = p.dw_time_format;
                        }
                    }
                    _ => return MCIERR_BAD_TIME_FORMAT,
                }
            }
            if (flags & MCI_SET_AUDIO) != 0 && (flags & MCI_TEST) == 0 {
                if (flags & MCI_SET_ON) != 0 {
                    dev.audio_on = true;
                } else if (flags & MCI_SET_OFF) != 0 {
                    dev.audio_on = false;
                }
            }
            if (flags & MCI_SET_VIDEO) != 0 && (flags & MCI_TEST) == 0 {
                if (flags & MCI_SET_ON) != 0 {
                    dev.video_on = true;
                } else if (flags & MCI_SET_OFF) != 0 {
                    dev.video_on = false;
                }
            }
            0
        }
        MCI_STATUS => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_STATUS_ITEM) == 0 {
                return MCIERR_UNRECOGNIZED_COMMAND;
            }
            let mut p = std::ptr::read_unaligned(dw_param2 as *const MciStatusParms);
            let ret;
            match p.dw_item {
                MCI_STATUS_LENGTH => {
                    p.dw_return = dev.frames_to_cur_format(dev.total_frames) as usize;
                    ret = MCI_INTEGER_RETURNED;
                }
                MCI_STATUS_POSITION => {
                    p.dw_return = dev.frames_to_cur_format(dev.current_frame) as usize;
                    ret = MCI_INTEGER_RETURNED;
                }
                MCI_STATUS_MODE => {
                    p.dw_return = make_mci_resource(dev.mode, dev.mode);
                    ret = MCI_RESOURCE_RETURNED;
                }
                MCI_STATUS_TIME_FORMAT => {
                    let s_id = if dev.time_format == MCI_FORMAT_MILLISECONDS {
                        MCI_FORMAT_MILLISECONDS_S
                    } else {
                        MCI_FORMAT_FRAMES_S
                    };
                    p.dw_return = make_mci_resource(dev.time_format, s_id);
                    ret = MCI_RESOURCE_RETURNED;
                }
                MCI_STATUS_READY | MCI_STATUS_MEDIA_PRESENT => {
                    p.dw_return = make_mci_resource(1, MCI_TRUE_RES);
                    ret = MCI_RESOURCE_RETURNED;
                }
                MCI_DGV_STATUS_FRAME_RATE => {
                    let fps_1000 = if dev.microsec_per_frame > 0 {
                        (1_000_000_000u64 / dev.microsec_per_frame as u64) as usize
                    } else {
                        30_000
                    };
                    p.dw_return = fps_1000;
                    ret = MCI_INTEGER_RETURNED;
                }
                MCI_DGV_STATUS_AUDIO => {
                    p.dw_return = if dev.audio_on {
                        make_mci_resource(1, MCI_TRUE_RES)
                    } else {
                        make_mci_resource(0, MCI_FALSE_RES)
                    };
                    ret = MCI_RESOURCE_RETURNED;
                }
                MCI_DGV_STATUS_WINDOW_VISIBLE => {
                    p.dw_return = if dev.visible {
                        make_mci_resource(1, MCI_TRUE_RES)
                    } else {
                        make_mci_resource(0, MCI_FALSE_RES)
                    };
                    ret = MCI_RESOURCE_RETURNED;
                }
                MCI_DGV_STATUS_HWND => {
                    p.dw_return = dev.hwnd;
                    ret = MCI_INTEGER_RETURNED;
                }
                _ => return MCIERR_UNSUPPORTED_FUNCTION,
            }
            std::ptr::write_unaligned(dw_param2 as *mut MciStatusParms, p);
            ret
        }
        MCI_GETDEVCAPS => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let mut p = std::ptr::read_unaligned(dw_param2 as *const MciGetDevCapsParms);
            match p.dw_item {
                MCI_GETDEVCAPS_CAN_PLAY
                | MCI_GETDEVCAPS_HAS_VIDEO
                | MCI_GETDEVCAPS_USES_FILES
                | MCI_GETDEVCAPS_COMPOUND_DEVICE => {
                    p.dw_return = make_mci_resource(1, MCI_TRUE_RES) as u32;
                }
                MCI_GETDEVCAPS_HAS_AUDIO => {
                    p.dw_return = if dev.has_audio {
                        make_mci_resource(1, MCI_TRUE_RES) as u32
                    } else {
                        make_mci_resource(0, MCI_FALSE_RES) as u32
                    };
                }
                MCI_GETDEVCAPS_CAN_RECORD | MCI_GETDEVCAPS_CAN_EJECT | MCI_GETDEVCAPS_CAN_SAVE => {
                    p.dw_return = make_mci_resource(0, MCI_FALSE_RES) as u32;
                }
                MCI_GETDEVCAPS_DEVICE_TYPE => {
                    p.dw_return =
                        make_mci_resource(MCI_DEVTYPE_DIGITAL_VIDEO, MCI_DEVTYPE_DIGITAL_VIDEO) as u32;
                }
                _ => return MCIERR_UNSUPPORTED_FUNCTION,
            }
            std::ptr::write_unaligned(dw_param2 as *mut MciGetDevCapsParms, p);
            MCI_RESOURCE_RETURNED
        }
        MCI_INFO => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let p = std::ptr::read_unaligned(dw_param2 as *const MciInfoParmsW);
            let text = if (flags & MCI_INFO_PRODUCT) != 0 {
                "Video for Windows AVI"
            } else if (flags & MCI_INFO_FILE) != 0 {
                dev.file_name.as_str()
            } else if (flags & MCI_DGV_INFO_TEXT) != 0 {
                dev.caption.as_str()
            } else {
                return MCIERR_UNRECOGNIZED_COMMAND;
            };
            if !p.lpstr_return.is_null() && p.dw_ret_size > 0 {
                write_wide_z(p.lpstr_return, p.dw_ret_size as usize, text);
            }
            0
        }
        MCI_WHERE => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let mut p = std::ptr::read_unaligned(dw_param2 as *const MciDgvRectParms);
            p.rc = if (flags & MCI_DGV_WHERE_SOURCE) != 0 {
                dev.src_rect
            } else if (flags & MCI_DGV_WHERE_DESTINATION) != 0 {
                dev.dst_rect
            } else {
                dev.dst_rect
            };
            std::ptr::write_unaligned(dw_param2 as *mut MciDgvRectParms, p);
            0
        }
        MCI_PUT => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let p = std::ptr::read_unaligned(dw_param2 as *const MciDgvRectParms);
            if (flags & MCI_TEST) == 0 {
                if (flags & MCI_DGV_PUT_SOURCE) != 0 {
                    dev.src_rect = p.rc;
                }
                if (flags & MCI_DGV_PUT_DESTINATION) != 0 {
                    dev.dst_rect = p.rc;
                }
            }
            0
        }
        MCI_WINDOW => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let p = std::ptr::read_unaligned(dw_param2 as *const MciDgvWindowParmsW);
            if (flags & MCI_TEST) == 0 {
                if (flags & MCI_DGV_WINDOW_HWND) != 0 {
                    dev.hwnd = p.h_wnd;
                }
                if (flags & MCI_DGV_WINDOW_STATE) != 0 {
                    dev.visible = p.n_cmd_show != 0;
                }
                if (flags & MCI_DGV_WINDOW_TEXT) != 0 && !p.lpstr_text.is_null() {
                    dev.caption = from_wide(p.lpstr_text);
                }
            }
            0
        }
        MCI_LOAD => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some(dev) = devs.get_mut(&dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            // MCI_LOAD_PARMSW: { dwCallback @+0, lpfilename @+8 }
            let lpfile = std::ptr::read_unaligned((dw_param2 as *const u8).add(8) as *const LPCWSTR);
            if lpfile.is_null() {
                return MCIERR_FILE_NOT_FOUND;
            }
            match dev.load_file(&from_wide(lpfile)) {
                Ok(()) => 0,
                Err(e) => e,
            }
        }
        MCI_CUE | MCI_REALIZE | MCI_UPDATE | MCI_BREAK | MCI_SETAUDIO | MCI_SETVIDEO
        | MCI_SIGNAL | MCI_CONFIGURE => {
            if !devs.contains_key(&dw_dev_id) {
                return MCIERR_INVALID_DEVICE_ID;
            }
            0
        }
        MCI_CAPTURE | MCI_COPY | MCI_CUT | MCI_DELETE | MCI_FREEZE | MCI_LIST | MCI_MONITOR
        | MCI_PASTE | MCI_QUALITY | MCI_RECORD | MCI_RESERVE | MCI_RESTORE | MCI_SAVE
        | MCI_UNDO | MCI_UNFREEZE => MCIERR_UNSUPPORTED_FUNCTION,
        _ => MCIERR_UNRECOGNIZED_COMMAND,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mciavi_driver_lifecycle_and_commands() {
        unsafe {
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_LOAD, 0, 0), 1);
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_QUERYCONFIGURE, 0, 0), 1);
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_INSTALL, 0, 0), DRVCNF_RESTART);

            let mut open_drv = MciOpenDriverParmsW {
                w_device_id: 42,
                lpstr_params: std::ptr::null_mut(),
                w_custom_command_table: 0,
                w_type: 0,
            };
            let dev_id = DriverProc(
                0,
                std::ptr::null_mut(),
                DRV_OPEN,
                0,
                (&mut open_drv as *mut MciOpenDriverParmsW) as isize,
            ) as usize;
            assert_eq!(dev_id, 42);
            let w_type = open_drv.w_type;
            assert_eq!(w_type, MCI_DEVTYPE_DIGITAL_VIDEO);

            // MCI_OPEN_DRIVER (no element)
            let open_parms = MciDgvOpenParmsW {
                dw_callback: 0,
                w_device_id: 42,
                lpstr_device_type: std::ptr::null(),
                lpstr_element_name: std::ptr::null(),
                lpstr_alias: std::ptr::null(),
                dw_style: 0,
                h_wnd_parent: 0,
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_OPEN_DRIVER,
                    0,
                    (&open_parms as *const MciDgvOpenParmsW) as isize,
                ),
                0
            );

            // MCI_PLAY -> MCI_STATUS(MODE) == MCI_MODE_PLAY
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), MCI_PLAY, 0, 0), 0);
            let mut st = MciStatusParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_STATUS_MODE,
                dw_track: 0,
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_STATUS,
                    MCI_STATUS_ITEM as isize,
                    (&mut st as *mut MciStatusParms) as isize,
                ),
                MCI_RESOURCE_RETURNED
            );
            let mode_ret = st.dw_return;
            assert_eq!(mode_ret & 0xFFFF, MCI_MODE_PLAY as usize);

            // MCI_GETDEVCAPS(CAN_PLAY)
            let mut caps = MciGetDevCapsParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_GETDEVCAPS_CAN_PLAY,
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_GETDEVCAPS,
                    0,
                    (&mut caps as *mut MciGetDevCapsParms) as isize,
                ),
                MCI_RESOURCE_RETURNED
            );
            let can_play = caps.dw_return;
            assert_eq!(can_play & 0xFFFF, 1);

            // MCI_RECORD unsupported
            assert_eq!(
                DriverProc(dev_id, std::ptr::null_mut(), MCI_RECORD, 0, 0),
                MCIERR_UNSUPPORTED_FUNCTION
            );

            // MCI_CLOSE_DRIVER + DRV_CLOSE
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn exports_and_avi_file_probe_status() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "mciavi32.dll").expect("mciavi32.dll missing");
        assert!(dll.exports.iter().any(|e| e.name == "DriverProc"));

        // Synthetic 640x360, 20fps (50_000 us/frame), 60 frames = 3000ms AVI
        let mut avih = vec![0u8; 56];
        avih[0..4].copy_from_slice(&50_000u32.to_le_bytes());
        avih[16..20].copy_from_slice(&60u32.to_le_bytes());
        avih[24..28].copy_from_slice(&1u32.to_le_bytes());
        avih[32..36].copy_from_slice(&640u32.to_le_bytes());
        avih[36..40].copy_from_slice(&360u32.to_le_bytes());
        let mut hdrl = Vec::new();
        hdrl.extend_from_slice(b"hdrl");
        hdrl.extend_from_slice(b"avih");
        hdrl.extend_from_slice(&(avih.len() as u32).to_le_bytes());
        hdrl.extend_from_slice(&avih);
        let mut avi = Vec::new();
        avi.extend_from_slice(b"RIFF");
        avi.extend_from_slice(&((4 + 8 + hdrl.len()) as u32).to_le_bytes());
        avi.extend_from_slice(b"AVI ");
        avi.extend_from_slice(b"LIST");
        avi.extend_from_slice(&(hdrl.len() as u32).to_le_bytes());
        avi.extend_from_slice(&hdrl);

        let dir = std::env::temp_dir().join("win32_rt_mciavi32_test");
        let _ = std::fs::create_dir_all(&dir);
        let host_avi = dir.join("movie.avi");
        std::fs::write(&host_avi, &avi).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("M:\\MciAviTest", &dir);

        unsafe {
            let mut drv_open = MciOpenDriverParmsW {
                w_device_id: 77,
                lpstr_params: std::ptr::null_mut(),
                w_custom_command_table: 0xFFFF,
                w_type: 0,
            };
            let dev_id = DriverProc(
                0,
                std::ptr::null_mut(),
                DRV_OPEN,
                0,
                (&mut drv_open as *mut MciOpenDriverParmsW) as isize,
            ) as usize;
            assert!(dev_id > 0);
            let wfile: Vec<u16> = "M:\\MciAviTest\\movie.avi\0".encode_utf16().collect();
            let open_parms = MciDgvOpenParmsW {
                dw_callback: 0,
                w_device_id: 77,
                lpstr_device_type: std::ptr::null(),
                lpstr_element_name: wfile.as_ptr(),
                lpstr_alias: std::ptr::null(),
                dw_style: 0,
                h_wnd_parent: 0,
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_OPEN_DRIVER,
                    MCI_OPEN_ELEMENT as isize,
                    (&open_parms as *const MciDgvOpenParmsW) as isize,
                ),
                0
            );
            let mut st = MciStatusParms {
                dw_callback: 0,
                dw_return: 0,
                dw_item: MCI_STATUS_LENGTH,
                dw_track: 0,
            };
            assert_eq!(
                DriverProc(dev_id, std::ptr::null_mut(), MCI_STATUS, MCI_STATUS_ITEM as isize, (&mut st as *mut MciStatusParms) as isize),
                MCI_INTEGER_RETURNED
            );
            let len_frames = st.dw_return;
            assert_eq!(len_frames, 60);

            st.dw_item = MCI_DGV_STATUS_FRAME_RATE;
            assert_eq!(
                DriverProc(dev_id, std::ptr::null_mut(), MCI_STATUS, MCI_STATUS_ITEM as isize, (&mut st as *mut MciStatusParms) as isize),
                MCI_INTEGER_RETURNED
            );
            let fps_1000 = st.dw_return;
            assert_eq!(fps_1000, 20_000);

            let mut wp = MciDgvRectParms { dw_callback: 0, rc: [0; 4] };
            assert_eq!(
                DriverProc(dev_id, std::ptr::null_mut(), MCI_WHERE, MCI_DGV_WHERE_SOURCE as isize, (&mut wp as *mut MciDgvRectParms) as isize),
                0
            );
            let src_rc = wp.rc;
            assert_eq!(src_rc, [0, 0, 640, 360]);

            assert_eq!(
                DriverProc(dev_id, std::ptr::null_mut(), MCI_WHERE, MCI_DGV_WHERE_DESTINATION as isize, (&mut wp as *mut MciDgvRectParms) as isize),
                0
            );
            let dst_rc = wp.rc;
            assert_eq!(dst_rc, [0, 0, 640, 360]);

            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
        let _ = std::fs::remove_file(&host_avi);
        let _ = std::fs::remove_dir(&dir);
    }
}
