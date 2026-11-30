// Ported from Wine 11.23 dlls/mciqtz32/ (LGPL-2.1-or-later)
//! `mciqtz32.dll`: DirectShow-backed MCI Digital Video driver (`DriverProc`).
//!
//! Backs each opened MCI device with a real `quartz.dll` `CLSID_FilterGraph`
//! (`IGraphBuilder`, `IMediaControl`, `IMediaSeeking`, `IBasicVideo`, `IVideoWindow`,
//! `IBasicAudio`) and never invokes COM methods while holding its internal mutex.

use crate::com::{com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
use crate::misc::mciavi32::{
    make_mci_resource, MciDgvOpenParmsW, MciDgvRectParms, MciDgvStepParms, MciDgvWindowParmsW,
    MciGetDevCapsParms, MciInfoParmsW, MciOpenDriverParmsW, MciPlayParms, MciSeekParms,
    MciSetParms, MciStatusParms, DRVCNF_RESTART, DRV_CLOSE, DRV_CONFIGURE, DRV_DISABLE, DRV_ENABLE,
    DRV_FREE, DRV_INSTALL, DRV_LOAD, DRV_OPEN, DRV_QUERYCONFIGURE, DRV_REMOVE, MCIERR_BAD_TIME_FORMAT,
    MCIERR_FILE_NOT_FOUND, MCIERR_INVALID_DEVICE_ID, MCIERR_NULL_PARAMETER_BLOCK,
    MCIERR_UNRECOGNIZED_COMMAND, MCIERR_UNSUPPORTED_FUNCTION, MCI_BREAK, MCI_CAPTURE,
    MCI_CLOSE_DRIVER, MCI_CONFIGURE, MCI_COPY, MCI_CUE, MCI_CUT, MCI_DELETE,
    MCI_DEVTYPE_DIGITAL_VIDEO, MCI_DGV_INFO_TEXT, MCI_DGV_PUT_DESTINATION, MCI_DGV_PUT_SOURCE,
    MCI_DGV_STATUS_AUDIO, MCI_DGV_STATUS_FRAME_RATE, MCI_DGV_STATUS_HWND,
    MCI_DGV_STATUS_WINDOW_VISIBLE, MCI_DGV_STEP_FRAMES, MCI_DGV_STEP_REVERSE,
    MCI_DGV_WHERE_SOURCE, MCI_DGV_WINDOW_HWND, MCI_DGV_WINDOW_STATE, MCI_DGV_WINDOW_TEXT,
    MCI_FALSE_RES, MCI_FORMAT_FRAMES, MCI_FORMAT_FRAMES_S, MCI_FORMAT_MILLISECONDS,
    MCI_FORMAT_MILLISECONDS_S, MCI_FREEZE, MCI_FROM, MCI_GETDEVCAPS, MCI_GETDEVCAPS_CAN_EJECT,
    MCI_GETDEVCAPS_CAN_PLAY, MCI_GETDEVCAPS_CAN_RECORD, MCI_GETDEVCAPS_CAN_SAVE,
    MCI_GETDEVCAPS_COMPOUND_DEVICE, MCI_GETDEVCAPS_DEVICE_TYPE, MCI_GETDEVCAPS_HAS_AUDIO,
    MCI_GETDEVCAPS_HAS_VIDEO, MCI_GETDEVCAPS_USES_FILES, MCI_INFO, MCI_INFO_FILE, MCI_INFO_PRODUCT,
    MCI_INTEGER_RETURNED, MCI_LIST, MCI_LOAD, MCI_MODE_PAUSE, MCI_MODE_PLAY, MCI_MODE_STOP,
    MCI_MONITOR, MCI_OPEN_DRIVER, MCI_OPEN_ELEMENT, MCI_PASTE, MCI_PAUSE, MCI_PLAY, MCI_PUT,
    MCI_QUALITY, MCI_REALIZE, MCI_RECORD, MCI_RESERVE, MCI_RESOURCE_RETURNED, MCI_RESTORE,
    MCI_RESUME, MCI_SAVE, MCI_SEEK, MCI_SEEK_TO_END, MCI_SEEK_TO_START, MCI_SET, MCI_SETAUDIO,
    MCI_SETVIDEO, MCI_SET_AUDIO, MCI_SET_OFF, MCI_SET_ON, MCI_SET_TIME_FORMAT, MCI_SIGNAL,
    MCI_STATUS, MCI_STATUS_ITEM, MCI_STATUS_LENGTH, MCI_STATUS_MEDIA_PRESENT, MCI_STATUS_MODE,
    MCI_STATUS_POSITION, MCI_STATUS_READY, MCI_STATUS_TIME_FORMAT, MCI_STEP, MCI_STOP, MCI_TEST,
    MCI_TO, MCI_TRUE_RES, MCI_UNDO, MCI_UNFREEZE, MCI_UPDATE, MCI_WHERE, MCI_WINDOW,
};
use crate::misc::quartz::abi::{
    write_wide_z, AM_SEEKING_ABSOLUTE_POSITIONING, CLSID_FilterGraph, IID_IBasicAudio,
    IID_IBasicVideo, IID_IGraphBuilder, IID_IMediaControl, IID_IMediaSeeking, IID_IVideoWindow,
    STATE_PAUSED, STATE_RUNNING, STATE_STOPPED, TIME_FORMAT_FRAME, TIME_FORMAT_MEDIA_TIME,
};
use crate::strings::from_wide;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[derive(Clone)]
struct MciQtzDev {
    graph: usize, // AddRef'd IGraphBuilder*
    file_name: String,
    caption: String,
    time_format: u32,
    audio_on: bool,
    hwnd: usize,
    visible: bool,
}

static NEXT_QTZ_ID: AtomicUsize = AtomicUsize::new(1);
static QTZ_DEVS: LazyLock<Mutex<HashMap<usize, MciQtzDev>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn release_dev_graph(dev: MciQtzDev) {
    if dev.graph != 0 {
        let mut mc: *mut c_void = std::ptr::null_mut();
        if com_call_qi(dev.graph as *mut c_void, &IID_IMediaControl, &mut mc) == S_OK
            && !mc.is_null()
        {
            let _ = com_call_slot(mc, 9, 0, 0, 0); // Stop
            com_call_release(mc);
        }
        com_call_release(dev.graph as *mut c_void);
    }
}

/// Acquire an AddRef'd snapshot of the graph pointer outside the global map mutex.
unsafe fn snap_dev(dev_id: usize) -> Option<(usize, MciQtzDev)> {
    let dev = QTZ_DEVS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&dev_id)
        .cloned()?;
    if dev.graph != 0 {
        com_call_add_ref(dev.graph as *mut c_void);
    }
    Some((dev.graph, dev))
}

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
                NEXT_QTZ_ID.fetch_add(1, Ordering::Relaxed)
            };
            open.w_type = MCI_DEVTYPE_DIGITAL_VIDEO;
            open.w_custom_command_table = 0xFFFF;
            std::ptr::write_unaligned(dw_param2 as *mut MciOpenDriverParmsW, open);
            QTZ_DEVS.lock().unwrap_or_else(|e| e.into_inner()).insert(
                id,
                MciQtzDev {
                    graph: 0,
                    file_name: String::new(),
                    caption: String::from("DirectShow Video"),
                    time_format: MCI_FORMAT_MILLISECONDS,
                    audio_on: true,
                    hwnd: 0,
                    visible: true,
                },
            );
            return id as isize;
        }
        DRV_CLOSE => {
            let old = QTZ_DEVS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&dw_dev_id);
            if let Some(dev) = old {
                release_dev_graph(dev);
            }
            return 1;
        }
        _ => {}
    }

    if dw_dev_id == 0xFFFF_FFFF {
        return 1;
    }

    let flags = dw_param1 as u32;

    match w_msg {
        MCI_OPEN_DRIVER => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            // Create a real quartz FilterGraph outside the map lock.
            let mut fg: *mut c_void = std::ptr::null_mut();
            let hr = crate::misc::quartz::create_instance(
                &CLSID_FilterGraph,
                &IID_IGraphBuilder,
                std::ptr::null_mut(),
                &mut fg,
            )
            .unwrap_or(E_FAIL);
            if hr < 0 || fg.is_null() {
                return MCIERR_UNRECOGNIZED_COMMAND;
            }
            let p = std::ptr::read_unaligned(dw_param2 as *const MciDgvOpenParmsW);
            let mut file_name = String::new();
            if (flags & MCI_OPEN_ELEMENT) != 0 && !p.lpstr_element_name.is_null() {
                file_name = from_wide(p.lpstr_element_name);
                // IGraphBuilder::RenderFile = slot 13
                let rhr = com_call_slot(fg, 13, p.lpstr_element_name as u64, 0, 0);
                if rhr < 0 {
                    com_call_release(fg);
                    return MCIERR_FILE_NOT_FOUND;
                }
            }
            let old = {
                let mut devs = QTZ_DEVS.lock().unwrap_or_else(|e| e.into_inner());
                let entry = devs.entry(dw_dev_id).or_insert_with(|| MciQtzDev {
                    graph: 0,
                    file_name: String::new(),
                    caption: String::from("DirectShow Video"),
                    time_format: MCI_FORMAT_MILLISECONDS,
                    audio_on: true,
                    hwnd: 0,
                    visible: true,
                });
                entry.file_name = file_name;
                std::mem::replace(&mut entry.graph, fg as usize)
            };
            if old != 0 {
                com_call_release(old as *mut c_void);
            }
            0
        }
        MCI_CLOSE_DRIVER => {
            if (flags & MCI_TEST) != 0 {
                return 0;
            }
            let old = QTZ_DEVS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&dw_dev_id);
            if let Some(dev) = old {
                release_dev_graph(dev);
            }
            0
        }
        MCI_PLAY => {
            let Some((fg, dev)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 && fg != 0 {
                if dw_param2 != 0 && (flags & (MCI_FROM | MCI_TO)) != 0 {
                    let p = std::ptr::read_unaligned(dw_param2 as *const MciPlayParms);
                    let mut ms: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(fg as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK
                        && !ms.is_null()
                    {
                        let mut cur = if dev.time_format == MCI_FORMAT_MILLISECONDS {
                            (p.dw_from as i64) * 10_000
                        } else {
                            p.dw_from as i64
                        };
                        let mut stop = if dev.time_format == MCI_FORMAT_MILLISECONDS {
                            (p.dw_to as i64) * 10_000
                        } else {
                            p.dw_to as i64
                        };
                        let cf = if (flags & MCI_FROM) != 0 {
                            AM_SEEKING_ABSOLUTE_POSITIONING
                        } else {
                            0
                        };
                        let sf = if (flags & MCI_TO) != 0 {
                            AM_SEEKING_ABSOLUTE_POSITIONING
                        } else {
                            0
                        };
                        let _ = com_call_slot_raw(
                            ms,
                            14,
                            &[
                                (&mut cur as *mut i64) as u64,
                                cf as u64,
                                (&mut stop as *mut i64) as u64,
                                sf as u64,
                            ],
                        );
                        com_call_release(ms);
                    }
                }
                let mut mc: *mut c_void = std::ptr::null_mut();
                if com_call_qi(fg as *mut c_void, &IID_IMediaControl, &mut mc) == S_OK
                    && !mc.is_null()
                {
                    let _ = com_call_slot(mc, 7, 0, 0, 0); // Run
                    com_call_release(mc);
                }
            }
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_STOP | MCI_PAUSE | MCI_RESUME => {
            let Some((fg, _)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 && fg != 0 {
                let mut mc: *mut c_void = std::ptr::null_mut();
                if com_call_qi(fg as *mut c_void, &IID_IMediaControl, &mut mc) == S_OK
                    && !mc.is_null()
                {
                    let slot = match w_msg {
                        MCI_STOP => 9,
                        MCI_PAUSE => 8,
                        _ => 7,
                    };
                    let _ = com_call_slot(mc, slot, 0, 0, 0);
                    com_call_release(mc);
                }
            }
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_SEEK => {
            let Some((fg, dev)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 && fg != 0 {
                let mut ms: *mut c_void = std::ptr::null_mut();
                if com_call_qi(fg as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK
                    && !ms.is_null()
                {
                    let mut target = 0i64;
                    if (flags & MCI_SEEK_TO_END) != 0 {
                        let _ = com_call_slot(ms, 10, (&mut target as *mut i64) as u64, 0, 0);
                    } else if (flags & MCI_SEEK_TO_START) != 0 {
                        target = 0;
                    } else if (flags & MCI_TO) != 0 && dw_param2 != 0 {
                        let p = std::ptr::read_unaligned(dw_param2 as *const MciSeekParms);
                        target = if dev.time_format == MCI_FORMAT_MILLISECONDS {
                            (p.dw_to as i64) * 10_000
                        } else {
                            p.dw_to as i64
                        };
                    }
                    let _ = com_call_slot_raw(
                        ms,
                        14,
                        &[
                            (&mut target as *mut i64) as u64,
                            AM_SEEKING_ABSOLUTE_POSITIONING as u64,
                            0,
                            0,
                        ],
                    );
                    com_call_release(ms);
                }
            }
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_STEP => {
            let Some((fg, _)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_TEST) == 0 && fg != 0 {
                let frames = if (flags & MCI_DGV_STEP_FRAMES) != 0 && dw_param2 != 0 {
                    std::ptr::read_unaligned(dw_param2 as *const MciDgvStepParms).dw_frames as i64
                } else {
                    1
                };
                let signed = if (flags & MCI_DGV_STEP_REVERSE) != 0 {
                    -frames
                } else {
                    frames
                };
                let mut ms: *mut c_void = std::ptr::null_mut();
                if com_call_qi(fg as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK
                    && !ms.is_null()
                {
                    let mut cur = 0i64;
                    let _ = com_call_slot(ms, 12, (&mut cur as *mut i64) as u64, 0, 0);
                    let mut next = cur.saturating_add(signed.saturating_mul(333_333)).max(0);
                    let _ = com_call_slot_raw(
                        ms,
                        14,
                        &[
                            (&mut next as *mut i64) as u64,
                            AM_SEEKING_ABSOLUTE_POSITIONING as u64,
                            0,
                            0,
                        ],
                    );
                    com_call_release(ms);
                }
            }
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_SET => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let p = std::ptr::read_unaligned(dw_param2 as *const MciSetParms);
            let fg_opt = {
                let mut devs = QTZ_DEVS.lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = devs.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID;
                };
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
                if dev.graph != 0 {
                    Some((dev.graph, dev.time_format, dev.audio_on))
                } else {
                    None
                }
            };
            if let Some((fg, tf, audio_on)) = fg_opt {
                com_call_add_ref(fg as *mut c_void);
                if (flags & MCI_SET_TIME_FORMAT) != 0 && (flags & MCI_TEST) == 0 {
                    let mut ms: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(fg as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK
                        && !ms.is_null()
                    {
                        let fmt = if tf == MCI_FORMAT_FRAMES {
                            &TIME_FORMAT_FRAME
                        } else {
                            &TIME_FORMAT_MEDIA_TIME
                        };
                        let _ = com_call_slot(ms, 9, (fmt as *const crate::com::Guid) as u64, 0, 0);
                        com_call_release(ms);
                    }
                }
                if (flags & MCI_SET_AUDIO) != 0 && (flags & MCI_TEST) == 0 {
                    let mut ba: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(fg as *mut c_void, &IID_IBasicAudio, &mut ba) == S_OK
                        && !ba.is_null()
                    {
                        let vol: i32 = if audio_on { 0 } else { -10_000 };
                        let _ = com_call_slot(ba, 7, vol as u32 as u64, 0, 0);
                        com_call_release(ba);
                    }
                }
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_STATUS => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some((fg, dev)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if (flags & MCI_STATUS_ITEM) == 0 {
                if fg != 0 {
                    com_call_release(fg as *mut c_void);
                }
                return MCIERR_UNRECOGNIZED_COMMAND;
            }
            let mut p = std::ptr::read_unaligned(dw_param2 as *const MciStatusParms);
            let mut ret = MCI_INTEGER_RETURNED;
            match p.dw_item {
                MCI_STATUS_LENGTH => {
                    let mut dur = 0i64;
                    if fg != 0 {
                        let mut ms: *mut c_void = std::ptr::null_mut();
                        if com_call_qi(fg as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK
                            && !ms.is_null()
                        {
                            let _ = com_call_slot(ms, 10, (&mut dur as *mut i64) as u64, 0, 0);
                            com_call_release(ms);
                        }
                    }
                    p.dw_return = if dev.time_format == MCI_FORMAT_MILLISECONDS {
                        (dur.max(0) / 10_000) as usize
                    } else {
                        dur.max(0) as usize
                    };
                }
                MCI_STATUS_POSITION => {
                    let mut cur = 0i64;
                    if fg != 0 {
                        let mut ms: *mut c_void = std::ptr::null_mut();
                        if com_call_qi(fg as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK
                            && !ms.is_null()
                        {
                            let _ = com_call_slot(ms, 12, (&mut cur as *mut i64) as u64, 0, 0);
                            com_call_release(ms);
                        }
                    }
                    p.dw_return = if dev.time_format == MCI_FORMAT_MILLISECONDS {
                        (cur.max(0) / 10_000) as usize
                    } else {
                        cur.max(0) as usize
                    };
                }
                MCI_STATUS_MODE => {
                    let mut st = STATE_STOPPED;
                    if fg != 0 {
                        let mut mc: *mut c_void = std::ptr::null_mut();
                        if com_call_qi(fg as *mut c_void, &IID_IMediaControl, &mut mc) == S_OK
                            && !mc.is_null()
                        {
                            let _ = com_call_slot(mc, 10, 0, (&mut st as *mut i32) as u64, 0);
                            com_call_release(mc);
                        }
                    }
                    let mode = match st {
                        STATE_RUNNING => MCI_MODE_PLAY,
                        STATE_PAUSED => MCI_MODE_PAUSE,
                        _ => MCI_MODE_STOP,
                    };
                    p.dw_return = make_mci_resource(mode, mode);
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
                    p.dw_return = 30_000;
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
                }
                _ => {
                    if fg != 0 {
                        com_call_release(fg as *mut c_void);
                    }
                    return MCIERR_UNSUPPORTED_FUNCTION;
                }
            }
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            std::ptr::write_unaligned(dw_param2 as *mut MciStatusParms, p);
            ret
        }
        MCI_GETDEVCAPS => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            if !QTZ_DEVS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&dw_dev_id)
            {
                return MCIERR_INVALID_DEVICE_ID;
            }
            let mut p = std::ptr::read_unaligned(dw_param2 as *const MciGetDevCapsParms);
            match p.dw_item {
                MCI_GETDEVCAPS_CAN_PLAY
                | MCI_GETDEVCAPS_HAS_VIDEO
                | MCI_GETDEVCAPS_HAS_AUDIO
                | MCI_GETDEVCAPS_USES_FILES
                | MCI_GETDEVCAPS_COMPOUND_DEVICE => {
                    p.dw_return = make_mci_resource(1, MCI_TRUE_RES) as u32;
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
            let Some((fg, dev)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            let p = std::ptr::read_unaligned(dw_param2 as *const MciInfoParmsW);
            let text = if (flags & MCI_INFO_PRODUCT) != 0 {
                "DirectShow MCI Quartz"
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
            let Some((fg, _)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let mut p = std::ptr::read_unaligned(dw_param2 as *const MciDgvRectParms);
            let mut rc = [0i32; 4];
            if fg != 0 {
                let mut bv: *mut c_void = std::ptr::null_mut();
                if com_call_qi(fg as *mut c_void, &IID_IBasicVideo, &mut bv) == S_OK && !bv.is_null()
                {
                    let slot = if (flags & MCI_DGV_WHERE_SOURCE) != 0 { 29 } else { 32 };
                    let _ = com_call_slot_raw(
                        bv,
                        slot,
                        &[
                            (&mut rc[0] as *mut i32) as u64,
                            (&mut rc[1] as *mut i32) as u64,
                            (&mut rc[2] as *mut i32) as u64,
                            (&mut rc[3] as *mut i32) as u64,
                        ],
                    );
                    com_call_release(bv);
                }
                com_call_release(fg as *mut c_void);
            }
            p.rc = rc;
            std::ptr::write_unaligned(dw_param2 as *mut MciDgvRectParms, p);
            0
        }
        MCI_PUT => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some((fg, _)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let p = std::ptr::read_unaligned(dw_param2 as *const MciDgvRectParms);
            if (flags & MCI_TEST) == 0 && fg != 0 {
                let mut bv: *mut c_void = std::ptr::null_mut();
                if com_call_qi(fg as *mut c_void, &IID_IBasicVideo, &mut bv) == S_OK && !bv.is_null()
                {
                    let rc = p.rc;
                    if (flags & MCI_DGV_PUT_SOURCE) != 0 {
                        let _ = com_call_slot_raw(
                            bv,
                            28,
                            &[rc[0] as u64, rc[1] as u64, rc[2] as u64, rc[3] as u64],
                        );
                    }
                    if (flags & MCI_DGV_PUT_DESTINATION) != 0 {
                        let _ = com_call_slot_raw(
                            bv,
                            31,
                            &[rc[0] as u64, rc[1] as u64, rc[2] as u64, rc[3] as u64],
                        );
                    }
                    com_call_release(bv);
                }
            }
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_WINDOW => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let p = std::ptr::read_unaligned(dw_param2 as *const MciDgvWindowParmsW);
            let fg_opt = {
                let mut devs = QTZ_DEVS.lock().unwrap_or_else(|e| e.into_inner());
                let Some(dev) = devs.get_mut(&dw_dev_id) else {
                    return MCIERR_INVALID_DEVICE_ID;
                };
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
                if dev.graph != 0 {
                    Some((dev.graph, dev.hwnd, dev.visible))
                } else {
                    None
                }
            };
            if let Some((fg, hwnd, visible)) = fg_opt {
                com_call_add_ref(fg as *mut c_void);
                if (flags & MCI_TEST) == 0 {
                    let mut vw: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(fg as *mut c_void, &IID_IVideoWindow, &mut vw) == S_OK
                        && !vw.is_null()
                    {
                        if (flags & MCI_DGV_WINDOW_HWND) != 0 {
                            let _ = com_call_slot(vw, 29, hwnd as u64, 0, 0);
                        }
                        if (flags & MCI_DGV_WINDOW_STATE) != 0 {
                            let v = if visible { -1i32 } else { 0 };
                            let _ = com_call_slot(vw, 19, v as u32 as u64, 0, 0);
                        }
                        if (flags & MCI_DGV_WINDOW_TEXT) != 0 && !p.lpstr_text.is_null() {
                            let _ = com_call_slot(vw, 7, p.lpstr_text as u64, 0, 0);
                        }
                        com_call_release(vw);
                    }
                }
                com_call_release(fg as *mut c_void);
            }
            0
        }
        MCI_LOAD => {
            if dw_param2 == 0 {
                return MCIERR_NULL_PARAMETER_BLOCK;
            }
            let Some((fg, _)) = snap_dev(dw_dev_id) else {
                return MCIERR_INVALID_DEVICE_ID;
            };
            let lpfile = std::ptr::read_unaligned((dw_param2 as *const u8).add(8) as *const LPCWSTR);
            let res = if lpfile.is_null() || fg == 0 {
                MCIERR_FILE_NOT_FOUND
            } else if com_call_slot(fg as *mut c_void, 13, lpfile as u64, 0, 0) < 0 {
                MCIERR_FILE_NOT_FOUND
            } else {
                let win_path = from_wide(lpfile);
                if let Some(d) = QTZ_DEVS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&dw_dev_id)
                {
                    d.file_name = win_path;
                }
                0
            };
            if fg != 0 {
                com_call_release(fg as *mut c_void);
            }
            res
        }
        MCI_CUE | MCI_REALIZE | MCI_UPDATE | MCI_BREAK | MCI_SETAUDIO | MCI_SETVIDEO
        | MCI_SIGNAL | MCI_CONFIGURE => {
            if !QTZ_DEVS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&dw_dev_id)
            {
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
    fn mciqtz_directshow_backed_lifecycle() {
        unsafe {
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_LOAD, 0, 0), 1);

            let mut open_drv = MciOpenDriverParmsW {
                w_device_id: 77,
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
            assert_eq!(dev_id, 77);

            let open_parms = MciDgvOpenParmsW {
                dw_callback: 0,
                w_device_id: 77,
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

            // Play -> Status(MODE) queries underlying quartz IMediaControl -> PLAY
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
            let mode = st.dw_return;
            assert_eq!(mode & 0xFFFF, MCI_MODE_PLAY as usize);

            // Pause -> PAUSE
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), MCI_PAUSE, 0, 0), 0);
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
            let mode2 = st.dw_return;
            assert_eq!(mode2 & 0xFFFF, MCI_MODE_PAUSE as usize);

            // Put / Where delegates to quartz IBasicVideo
            let put_parms = MciDgvRectParms {
                dw_callback: 0,
                rc: [10, 20, 640, 480],
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_PUT,
                    MCI_DGV_PUT_DESTINATION as isize,
                    (&put_parms as *const MciDgvRectParms) as isize,
                ),
                0
            );
            let mut where_parms = MciDgvRectParms {
                dw_callback: 0,
                rc: [0; 4],
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_WHERE,
                    0,
                    (&mut where_parms as *mut MciDgvRectParms) as isize,
                ),
                0
            );
            let got_rc = where_parms.rc;
            assert_eq!(got_rc, [10, 20, 640, 480]);

            // MCI_SET (time format + audio) and MCI_WINDOW exercise lock-released AddRef paths
            let set_parms = MciSetParms {
                dw_callback: 0,
                dw_time_format: MCI_FORMAT_FRAMES,
                dw_audio: 0,
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_SET,
                    (MCI_SET_TIME_FORMAT | MCI_SET_AUDIO | MCI_SET_OFF) as isize,
                    (&set_parms as *const MciSetParms) as isize,
                ),
                0
            );
            let cap_w: Vec<u16> = "Quartz Test\0".encode_utf16().collect();
            let win_parms = MciDgvWindowParmsW {
                dw_callback: 0,
                h_wnd: 0x1234,
                n_cmd_show: 1,
                lpstr_text: cap_w.as_ptr(),
            };
            assert_eq!(
                DriverProc(
                    dev_id,
                    std::ptr::null_mut(),
                    MCI_WINDOW,
                    (MCI_DGV_WINDOW_HWND | MCI_DGV_WINDOW_STATE | MCI_DGV_WINDOW_TEXT) as isize,
                    (&win_parms as *const MciDgvWindowParmsW) as isize,
                ),
                0
            );

            // Close releases FilterGraph cleanly
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), MCI_CLOSE_DRIVER, 0, 0), 0);
            assert_eq!(DriverProc(dev_id, std::ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn exports_present_in_mciqtz32_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "mciqtz32.dll").expect("mciqtz32.dll missing");
        assert!(dll.exports.iter().any(|e| e.name == "DriverProc"));
    }
}
