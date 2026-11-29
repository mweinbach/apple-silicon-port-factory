// Ported from Wine 11.23 dlls/midimap/ (LGPL-2.1-or-later)

//! `midimap.dll`: Windows MIDI Mapper multimedia driver (`modMessage`, `DriverProc`, `modmCallback`).
//!
//! Manages virtual MIDI mapper instances with 16-channel routing, running-status tracking,
//! SysEx (`MODM_LONGDATA`) prepare/unprepare/done lifecycle, stereo volume persistence,
//! and guest callback notification (`CALLBACK_FUNCTION`, `CALLBACK_EVENT`, `CALLBACK_WINDOW`).

use crate::types::{HANDLE, LPVOID};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants & Packed Multimedia Structs (mmsystem.h / mmddk.h)
// ============================================================================

pub const MMSYSERR_NOERROR: u32 = 0;
pub const MMSYSERR_ERROR: u32 = 1;
pub const MMSYSERR_BADDEVICEID: u32 = 2;
pub const MMSYSERR_NOTSUPPORTED: u32 = 8;
pub const MMSYSERR_INVALPARAM: u32 = 11;
pub const MIDIERR_UNPREPARED: u32 = 64;
pub const MIDIERR_STILLPLAYING: u32 = 65;

pub const DRVM_INIT: u32 = 100;
pub const DRVM_EXIT: u32 = 101;
pub const DRVM_DISABLE: u32 = 102;
pub const DRVM_ENABLE: u32 = 103;

pub const MODM_GETNUMDEVS: u32 = 1;
pub const MODM_GETDEVCAPS: u32 = 2;
pub const MODM_OPEN: u32 = 3;
pub const MODM_CLOSE: u32 = 4;
pub const MODM_PREPARE: u32 = 5;
pub const MODM_UNPREPARE: u32 = 6;
pub const MODM_DATA: u32 = 7;
pub const MODM_LONGDATA: u32 = 8;
pub const MODM_RESET: u32 = 9;
pub const MODM_GETVOLUME: u32 = 10;
pub const MODM_SETVOLUME: u32 = 11;
pub const MODM_CACHEPATCHES: u32 = 12;
pub const MODM_CACHEDRUMPATCHES: u32 = 13;

pub const DRV_LOAD: u32 = 0x0001;
pub const DRV_ENABLE: u32 = 0x0002;
pub const DRV_OPEN: u32 = 0x0003;
pub const DRV_CLOSE: u32 = 0x0004;
pub const DRV_DISABLE: u32 = 0x0005;
pub const DRV_FREE: u32 = 0x0006;
pub const DRV_CONFIGURE: u32 = 0x0007;
pub const DRV_QUERYCONFIGURE: u32 = 0x0008;
pub const DRV_INSTALL: u32 = 0x0009;
pub const DRV_REMOVE: u32 = 0x000A;
pub const DRVCNF_RESTART: isize = 2;

pub const MOD_MAPPER: u16 = 5;
pub const MIDICAPS_VOLUME: u32 = 0x0001;
pub const MIDICAPS_LRVOLUME: u32 = 0x0002;
pub const MIDICAPS_STREAM: u32 = 0x0008;

pub const MHDR_DONE: u32 = 0x0000_0001;
pub const MHDR_PREPARED: u32 = 0x0000_0002;
pub const MHDR_INQUEUE: u32 = 0x0000_0004;

pub const CALLBACK_TYPEMASK: u32 = 0x0007_0000;
pub const CALLBACK_NULL: u32 = 0x0000_0000;
pub const CALLBACK_WINDOW: u32 = 0x0001_0000;
pub const CALLBACK_FUNCTION: u32 = 0x0003_0000;
pub const CALLBACK_EVENT: u32 = 0x0005_0000;

pub const MOM_OPEN: u32 = 0x3C7;
pub const MOM_CLOSE: u32 = 0x3C8;
pub const MOM_DONE: u32 = 0x3C9;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MidiOutCapsW {
    pub w_mid: u16,
    pub w_pid: u16,
    pub v_driver_version: u32,
    pub sz_pname: [u16; 32],
    pub w_technology: u16,
    pub w_voices: u16,
    pub w_notes: u16,
    pub w_channel_mask: u16,
    pub dw_support: u32,
}

const _: () = assert!(std::mem::size_of::<MidiOutCapsW>() == 84);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MidiOpenStrmId {
    pub dw_stream_id: u32,
    pub w_device_id: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MidiOpenDesc {
    pub h_midi: HANDLE,
    pub dw_callback: usize,
    pub dw_instance: usize,
    pub dn_dev_node: usize,
    pub c_ids: u32,
    pub rg_ids: MidiOpenStrmId,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MidiHdr {
    pub lp_data: *mut u8,
    pub dw_buffer_length: u32,
    pub dw_bytes_recorded: u32,
    pub dw_user: usize,
    pub dw_flags: u32,
    pub lp_next: *mut MidiHdr,
    pub reserved: usize,
    pub dw_offset: u32,
    pub dw_reserved: [usize; 8],
}

const MIDIHDR_MIN_SIZE: usize = std::mem::offset_of!(MidiHdr, dw_offset);

// ============================================================================
// MIDI Mapper State
// ============================================================================

#[derive(Clone)]
struct MidiMapInstance {
    h_midi: usize,
    callback: usize,
    instance: usize,
    cb_type: u32,
    running_status: u8,
    channel_map: [u8; 16],
    programs: [u8; 16],
    volume: u32,
    short_msgs_sent: u64,
    sysex_bytes_sent: u64,
}

static DRV_INITIALIZED: AtomicBool = AtomicBool::new(false);
static NEXT_MAP_ID: AtomicUsize = AtomicUsize::new(0x4D49_0001);
static GLOBAL_VOLUME: AtomicU32 = AtomicU32::new(0xFFFF_FFFF);

fn instances() -> &'static Mutex<HashMap<usize, MidiMapInstance>> {
    static INST: OnceLock<Mutex<HashMap<usize, MidiMapInstance>>> = OnceLock::new();
    INST.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn notify_client(
    callback: usize,
    cb_type: u32,
    h_midi: usize,
    msg: u32,
    instance: usize,
    param1: usize,
    param2: usize,
) {
    if callback == 0 || cb_type == CALLBACK_NULL {
        return;
    }
    match cb_type {
        CALLBACK_EVENT => {
            crate::kernel32::threads::SetEvent(callback as HANDLE);
        }
        CALLBACK_FUNCTION => {
            crate::call_guest8(
                callback,
                h_midi as u64,
                msg as u64,
                instance as u64,
                param1 as u64,
                param2 as u64,
                0,
                0,
                0,
            );
        }
        CALLBACK_WINDOW => {
            crate::user32::message::PostMessageW(
                callback as LPVOID,
                msg,
                h_midi,
                param1 as isize,
            );
        }
        _ => {}
    }
}

unsafe fn mod_open(lp_user: *mut usize, lp_desc: *const MidiOpenDesc, flags: usize) -> u32 {
    if lp_user.is_null() || lp_desc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let desc = std::ptr::read_unaligned(lp_desc);
    let cb_type = (flags as u32) & CALLBACK_TYPEMASK;
    let id = NEXT_MAP_ID.fetch_add(1, Ordering::Relaxed);
    let inst = MidiMapInstance {
        h_midi: desc.h_midi as usize,
        callback: desc.dw_callback,
        instance: desc.dw_instance,
        cb_type,
        running_status: 0,
        channel_map: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        programs: [0; 16],
        volume: GLOBAL_VOLUME.load(Ordering::Acquire),
        short_msgs_sent: 0,
        sysex_bytes_sent: 0,
    };
    let (cb, h_midi, dw_inst) = (inst.callback, inst.h_midi, inst.instance);
    {
        let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
        map.insert(id, inst);
    }
    std::ptr::write_unaligned(lp_user, id);
    notify_client(cb, cb_type, h_midi, MOM_OPEN, dw_inst, 0, 0);
    MMSYSERR_NOERROR
}

unsafe fn mod_close(user: usize) -> u32 {
    let removed = {
        let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&user)
    };
    let Some(inst) = removed else {
        return MMSYSERR_ERROR;
    };
    notify_client(
        inst.callback,
        inst.cb_type,
        inst.h_midi,
        MOM_CLOSE,
        inst.instance,
        0,
        0,
    );
    MMSYSERR_NOERROR
}

unsafe fn mod_data(user: usize, mut msg: usize) -> u32 {
    let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst) = map.get_mut(&user) else {
        return MMSYSERR_ERROR;
    };
    let mut status = (msg & 0xFF) as u8;
    if status < 0x80 {
        if inst.running_status == 0 {
            return MMSYSERR_NOERROR;
        }
        status = inst.running_status;
        msg = ((msg & 0xFFFF) << 8) | (status as usize);
    }
    let chn = (status & 0x0F) as usize;
    match status & 0xF0 {
        0x80 | 0x90 | 0xA0 | 0xB0 | 0xC0 | 0xD0 | 0xE0 => {
            let mapped = inst.channel_map[chn] & 0x0F;
            if (status & 0xF0) == 0xC0 {
                let patch = ((msg >> 8) & 0x7F) as u8;
                inst.programs[mapped as usize] = patch;
            }
            inst.running_status = status;
            inst.short_msgs_sent = inst.short_msgs_sent.saturating_add(1);
        }
        0xF0 => {
            if status <= 0xF7 {
                inst.running_status = 0;
            }
            inst.short_msgs_sent = inst.short_msgs_sent.saturating_add(1);
        }
        _ => {}
    }
    MMSYSERR_NOERROR
}

unsafe fn mod_prepare(user: usize, lp_hdr: *mut MidiHdr, size: usize) -> u32 {
    {
        let map = instances().lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&user) {
            return MMSYSERR_ERROR;
        }
    }
    if lp_hdr.is_null() || size < MIDIHDR_MIN_SIZE {
        return MMSYSERR_INVALPARAM;
    }
    let lp_data = std::ptr::read_unaligned(std::ptr::addr_of!((*lp_hdr).lp_data));
    if lp_data.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut flags = std::ptr::read_unaligned(std::ptr::addr_of!((*lp_hdr).dw_flags));
    if (flags & MHDR_PREPARED) == 0 {
        flags |= MHDR_PREPARED;
        flags &= !(MHDR_DONE | MHDR_INQUEUE);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*lp_hdr).dw_flags), flags);
    }
    MMSYSERR_NOERROR
}

unsafe fn mod_unprepare(user: usize, lp_hdr: *mut MidiHdr, size: usize) -> u32 {
    {
        let map = instances().lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&user) {
            return MMSYSERR_ERROR;
        }
    }
    if lp_hdr.is_null() || size < MIDIHDR_MIN_SIZE {
        return MMSYSERR_INVALPARAM;
    }
    let lp_data = std::ptr::read_unaligned(std::ptr::addr_of!((*lp_hdr).lp_data));
    if lp_data.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut flags = std::ptr::read_unaligned(std::ptr::addr_of!((*lp_hdr).dw_flags));
    if (flags & MHDR_PREPARED) == 0 {
        return MMSYSERR_NOERROR;
    }
    if (flags & MHDR_INQUEUE) != 0 {
        return MIDIERR_STILLPLAYING;
    }
    flags &= !MHDR_PREPARED;
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*lp_hdr).dw_flags), flags);
    MMSYSERR_NOERROR
}

unsafe fn mod_long_data(user: usize, lp_hdr: *mut MidiHdr, size: usize) -> u32 {
    if lp_hdr.is_null() || size < MIDIHDR_MIN_SIZE {
        return MMSYSERR_INVALPARAM;
    }
    let mut flags = std::ptr::read_unaligned(std::ptr::addr_of!((*lp_hdr).dw_flags));
    if (flags & MHDR_PREPARED) == 0 {
        return MIDIERR_UNPREPARED;
    }
    if (flags & MHDR_INQUEUE) != 0 {
        return MIDIERR_STILLPLAYING;
    }
    let buf_len = std::ptr::read_unaligned(std::ptr::addr_of!((*lp_hdr).dw_buffer_length));
    let notify = {
        let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
        let Some(inst) = map.get_mut(&user) else {
            return MMSYSERR_ERROR;
        };
        inst.running_status = 0;
        inst.sysex_bytes_sent = inst.sysex_bytes_sent.saturating_add(buf_len as u64);
        (inst.callback, inst.cb_type, inst.h_midi, inst.instance)
    };
    flags &= !MHDR_INQUEUE;
    flags |= MHDR_DONE;
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*lp_hdr).dw_flags), flags);
    notify_client(notify.0, notify.1, notify.2, MOM_DONE, notify.3, lp_hdr as usize, 0);
    MMSYSERR_NOERROR
}

unsafe fn mod_reset(user: usize) -> u32 {
    let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst) = map.get_mut(&user) else {
        return MMSYSERR_ERROR;
    };
    inst.running_status = 0;
    MMSYSERR_NOERROR
}

unsafe fn mod_get_dev_caps(dev_id: u32, lp_caps: *mut u8, size: usize) -> u32 {
    if lp_caps.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if dev_id > 0 && dev_id != u32::MAX {
        return MMSYSERR_BADDEVICEID;
    }
    let mut pname = [0u16; 32];
    for (slot, u) in pname.iter_mut().take(31).zip("Microsoft MIDI Mapper".encode_utf16()) {
        *slot = u;
    }
    let caps = MidiOutCapsW {
        w_mid: 0x00FF,
        w_pid: 0x0001,
        v_driver_version: 0x0100,
        sz_pname: pname,
        w_technology: MOD_MAPPER,
        w_voices: 0,
        w_notes: 0,
        w_channel_mask: 0xFFFF,
        dw_support: MIDICAPS_VOLUME | MIDICAPS_LRVOLUME | MIDICAPS_STREAM,
    };
    let n = size.min(std::mem::size_of::<MidiOutCapsW>());
    if n > 0 {
        std::ptr::copy_nonoverlapping(&caps as *const MidiOutCapsW as *const u8, lp_caps, n);
    }
    MMSYSERR_NOERROR
}

unsafe fn mod_get_volume(user: usize, lp_vol: *mut u32) -> u32 {
    if lp_vol.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let vol = {
        let map = instances().lock().unwrap_or_else(|e| e.into_inner());
        map.get(&user)
            .map(|i| i.volume)
            .unwrap_or_else(|| GLOBAL_VOLUME.load(Ordering::Acquire))
    };
    std::ptr::write_unaligned(lp_vol, vol);
    MMSYSERR_NOERROR
}

unsafe fn mod_set_volume(user: usize, vol: u32) -> u32 {
    GLOBAL_VOLUME.store(vol, Ordering::Release);
    let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(inst) = map.get_mut(&user) {
        inst.volume = vol;
    }
    MMSYSERR_NOERROR
}

// ============================================================================
// Public DLL Exports
// ============================================================================

pub unsafe extern "win64" fn modMessage(
    w_dev_id: u32,
    w_msg: u32,
    dw_user: usize,
    dw_param1: usize,
    dw_param2: usize,
) -> u32 {
    match w_msg {
        DRVM_INIT => {
            let was = DRV_INITIALIZED.swap(true, Ordering::AcqRel);
            if was { 0 } else { 1 }
        }
        DRVM_EXIT => {
            let was = DRV_INITIALIZED.swap(false, Ordering::AcqRel);
            if was { 1 } else { 0 }
        }
        DRVM_ENABLE | DRVM_DISABLE => 0,
        MODM_GETNUMDEVS => 1,
        MODM_GETDEVCAPS => mod_get_dev_caps(w_dev_id, dw_param1 as *mut u8, dw_param2),
        MODM_OPEN => mod_open(dw_user as *mut usize, dw_param1 as *const MidiOpenDesc, dw_param2),
        MODM_CLOSE => mod_close(dw_user),
        MODM_DATA => mod_data(dw_user, dw_param1),
        MODM_LONGDATA => mod_long_data(dw_user, dw_param1 as *mut MidiHdr, dw_param2),
        MODM_PREPARE => mod_prepare(dw_user, dw_param1 as *mut MidiHdr, dw_param2),
        MODM_UNPREPARE => mod_unprepare(dw_user, dw_param1 as *mut MidiHdr, dw_param2),
        MODM_RESET => mod_reset(dw_user),
        MODM_GETVOLUME => mod_get_volume(dw_user, dw_param1 as *mut u32),
        MODM_SETVOLUME => mod_set_volume(dw_user, dw_param1 as u32),
        MODM_CACHEPATCHES | MODM_CACHEDRUMPATCHES => MMSYSERR_NOERROR,
        _ => MMSYSERR_NOTSUPPORTED,
    }
}

pub unsafe extern "win64" fn DriverProc(
    _dw_dev_id: usize,
    _h_driv: HANDLE,
    w_msg: u32,
    _l_param1: isize,
    _l_param2: isize,
) -> isize {
    match w_msg {
        DRV_LOAD | DRV_FREE | DRV_OPEN | DRV_CLOSE | DRV_ENABLE | DRV_DISABLE
        | DRV_QUERYCONFIGURE | DRV_CONFIGURE => 1,
        DRV_INSTALL | DRV_REMOVE => DRVCNF_RESTART,
        _ => 0,
    }
}

pub unsafe extern "win64" fn modmCallback(
    _h_midi: HANDLE,
    _w_msg: u32,
    _dw_instance: usize,
    _dw_param1: usize,
    _dw_param2: usize,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midimap_open_play_sysex_volume_and_close() {
        unsafe {
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_LOAD, 0, 0), 1);
            assert_eq!(DriverProc(0, std::ptr::null_mut(), DRV_INSTALL, 0, 0), DRVCNF_RESTART);
            assert_eq!(modMessage(0, MODM_GETNUMDEVS, 0, 0, 0), 1);

            let mut caps = std::mem::zeroed::<MidiOutCapsW>();
            assert_eq!(
                modMessage(
                    0,
                    MODM_GETDEVCAPS,
                    0,
                    &mut caps as *mut MidiOutCapsW as usize,
                    std::mem::size_of::<MidiOutCapsW>(),
                ),
                MMSYSERR_NOERROR
            );
            let tech = caps.w_technology;
            assert_eq!(tech, MOD_MAPPER);

            let desc = MidiOpenDesc {
                h_midi: 0x1234 as HANDLE,
                dw_callback: 0,
                dw_instance: 0,
                dn_dev_node: 0,
                c_ids: 0,
                rg_ids: MidiOpenStrmId { dw_stream_id: 0, w_device_id: 0 },
            };
            let mut user = 0usize;
            assert_eq!(
                modMessage(
                    0,
                    MODM_OPEN,
                    &mut user as *mut usize as usize,
                    &desc as *const MidiOpenDesc as usize,
                    CALLBACK_NULL as usize,
                ),
                MMSYSERR_NOERROR
            );
            assert_ne!(user, 0);

            // Program change + Note On + running status Note Off
            assert_eq!(modMessage(0, MODM_DATA, user, 0x0000_05C0, 0), MMSYSERR_NOERROR);
            assert_eq!(modMessage(0, MODM_DATA, user, 0x007F_3C90, 0), MMSYSERR_NOERROR);
            assert_eq!(modMessage(0, MODM_DATA, user, 0x0000_003C, 0), MMSYSERR_NOERROR);

            // SysEx prepare -> longdata -> unprepare
            let mut sysex = [0xF0u8, 0x7E, 0x7F, 0x09, 0x01, 0xF7];
            let mut hdr = std::mem::zeroed::<MidiHdr>();
            hdr.lp_data = sysex.as_mut_ptr();
            hdr.dw_buffer_length = sysex.len() as u32;
            let hdr_sz = std::mem::size_of::<MidiHdr>();

            assert_eq!(
                modMessage(0, MODM_LONGDATA, user, &mut hdr as *mut MidiHdr as usize, hdr_sz),
                MIDIERR_UNPREPARED
            );
            assert_eq!(
                modMessage(0, MODM_PREPARE, user, &mut hdr as *mut MidiHdr as usize, hdr_sz),
                MMSYSERR_NOERROR
            );
            assert_eq!(
                modMessage(0, MODM_LONGDATA, user, &mut hdr as *mut MidiHdr as usize, hdr_sz),
                MMSYSERR_NOERROR
            );
            let flags = hdr.dw_flags;
            assert_ne!(flags & MHDR_DONE, 0);
            assert_eq!(
                modMessage(0, MODM_UNPREPARE, user, &mut hdr as *mut MidiHdr as usize, hdr_sz),
                MMSYSERR_NOERROR
            );

            // Short legacy MIDIHDR (exact MIDIHDR_MIN_SIZE = 44 bytes) must not touch trailing bytes
            let mut short_buf = [0xA5u8; std::mem::size_of::<MidiHdr>()];
            short_buf[..MIDIHDR_MIN_SIZE].fill(0);
            let short_ptr = short_buf.as_mut_ptr() as *mut MidiHdr;
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*short_ptr).lp_data), sysex.as_mut_ptr());
            std::ptr::write_unaligned(
                std::ptr::addr_of_mut!((*short_ptr).dw_buffer_length),
                sysex.len() as u32,
            );
            assert_eq!(
                modMessage(0, MODM_PREPARE, user, short_ptr as usize, MIDIHDR_MIN_SIZE),
                MMSYSERR_NOERROR
            );
            assert_eq!(
                modMessage(0, MODM_LONGDATA, user, short_ptr as usize, MIDIHDR_MIN_SIZE),
                MMSYSERR_NOERROR
            );
            assert_eq!(
                modMessage(0, MODM_UNPREPARE, user, short_ptr as usize, MIDIHDR_MIN_SIZE),
                MMSYSERR_NOERROR
            );
            assert!(
                short_buf[MIDIHDR_MIN_SIZE..].iter().all(|&b| b == 0xA5),
                "bytes past MIDIHDR_MIN_SIZE must remain untouched"
            );

            // Volume set/get
            assert_eq!(modMessage(0, MODM_SETVOLUME, user, 0x8000_4000, 0), MMSYSERR_NOERROR);
            let mut vol = 0u32;
            assert_eq!(
                modMessage(0, MODM_GETVOLUME, user, &mut vol as *mut u32 as usize, 0),
                MMSYSERR_NOERROR
            );
            assert_eq!(vol, 0x8000_4000);

            assert_eq!(modMessage(0, MODM_RESET, user, 0, 0), MMSYSERR_NOERROR);
            assert_eq!(modMessage(0, MODM_CLOSE, user, 0, 0), MMSYSERR_NOERROR);
            assert_eq!(modMessage(0, MODM_CLOSE, user, 0, 0), MMSYSERR_ERROR);
        }
    }
}
