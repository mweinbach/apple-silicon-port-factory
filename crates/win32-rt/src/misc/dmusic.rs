// Ported from Wine 11.23 dlls/dmusic/ (LGPL-2.1-or-later)
// Master clock handling adapted from Wine 12.0-rc2 dlls/dmusic/{dmusic.c,tests/dmusic.c}.
// Copyright (C) 2003-2004 Rok Mandeljc, 2012 Christian Costa (LGPL-2.1-or-later).
//
// DirectMusic Core (`dmusic.dll`):
//   CLSID_DirectMusic           -> IDirectMusic8 / IDirectMusic2 / IDirectMusic
//   CLSID_DirectMusicCollection -> IDirectMusicCollection + IDirectMusicObject + IPersistStream
//   Plus IDirectMusicPort (+ IDirectMusicPortDownload + IDirectMusicThru),
//   IDirectMusicBuffer, IDirectMusicInstrument, IDirectMusicDownloadedInstrument, IDirectMusicDownload.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

pub(crate) mod common;

use crate::com::{
    com_add_ref, com_release, qi_helper, read_guid, register_vtable, register_vtable_once,
    write_guid, write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::dmusic::common::{
    create_reference_clock, dmus_get_class_object, read_istream_all, safe_com_addref,
    safe_com_release, write_istream_all, write_wstr_ptr, write_wstr_slice, DmObjMeta,
    DmusBufferDesc, DmusClockInfo8, DmusObjectDesc, DmusPortCaps, DmusPortParams8,
    DmusSynthStats8, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, CLSID_DirectMusic,
    CLSID_DirectMusicCollection, CLSID_DirectMusicSynth, DMUS_E_BUFFER_FULL,
    DMUS_E_INVALIDPATCH, DMUS_E_INVALID_DOWNLOADID, DMUS_E_NOT_FOUND, DMUS_E_NO_MASTER_CLOCK,
    GUID_KSDATAFORMAT_SUBTYPE_MIDI, GUID_SystemClock, IID_IDirectMusic, IID_IDirectMusic2,
    IID_IDirectMusic8, IID_IDirectMusicBuffer, IID_IDirectMusicCollection,
    IID_IDirectMusicDownload, IID_IDirectMusicDownloadedInstrument, IID_IDirectMusicInstrument,
    IID_IDirectMusicObject, IID_IDirectMusicPort, IID_IDirectMusicPortDownload,
    IID_IDirectMusicThru, IID_IPersist, IID_IPersistStream,
};
use crate::misc::dmsynth::fill_synth_port_caps;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IDirectMusicBuffer (16 slots)
// ---------------------------------------------------------------------------

struct BufferInner {
    format: Guid,
    data: Vec<u8>,
    max_bytes: usize,
    used_bytes: usize,
    read_pos: usize,
    start_time: i64,
    last_event_time: i64,
}

static BUFFER_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

fn buffer_vtbl() -> *const usize {
    register_vtable_once(&BUFFER_VTBL, || {
        [
            buf_qi as *const () as usize,
            com_add_ref::<Mutex<BufferInner>> as *const () as usize,
            com_release::<Mutex<BufferInner>> as *const () as usize,
            buf_flush as *const () as usize,
            buf_total_time as *const () as usize,
            buf_pack_structured as *const () as usize,
            buf_pack_unstructured as *const () as usize,
            buf_reset_read_ptr as *const () as usize,
            buf_get_next_event as *const () as usize,
            buf_get_raw_buffer_ptr as *const () as usize,
            buf_get_start_time as *const () as usize,
            buf_get_used_bytes as *const () as usize,
            buf_get_max_bytes as *const () as usize,
            buf_get_buffer_format as *const () as usize,
            buf_set_start_time as *const () as usize,
            buf_set_used_bytes as *const () as usize,
        ]
    })
}

fn create_buffer(format: Guid, cap: usize) -> *mut c_void {
    let cap = cap.clamp(32, 4 * 1024 * 1024);
    let inner = Mutex::new(BufferInner {
        format,
        data: vec![0u8; cap],
        max_bytes: cap,
        used_bytes: 0,
        read_pos: 0,
        start_time: 0,
        last_event_time: 0,
    });
    ComObj::new(buffer_vtbl(), inner) as *mut c_void
}

unsafe extern "win64" fn buf_qi(
    this: *mut ComObj<Mutex<BufferInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicBuffer])
}

unsafe extern "win64" fn buf_flush(this: *mut ComObj<Mutex<BufferInner>>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.used_bytes = 0;
    st.read_pos = 0;
    st.start_time = 0;
    st.last_event_time = 0;
    S_OK
}

unsafe extern "win64" fn buf_total_time(
    this: *mut ComObj<Mutex<BufferInner>>,
    prt_time: *mut i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if prt_time.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let delta = if st.used_bytes == 0 {
        0
    } else {
        st.last_event_time.saturating_sub(st.start_time)
    };
    ptr::write_unaligned(prt_time, delta);
    S_OK
}

fn pack_event(st: &mut BufferInner, rt: i64, channel_group: u32, payload: &[u8], flags: u32) -> HRESULT {
    // DMUS_EVENTHEADER is 24 bytes: cbEvent(4), dwChannelGroup(4), rtDelta(8), dwFlags(4), pad(4)
    // Followed by payload padded to 8-byte alignment (QWORD_ALIGN)
    let hdr_sz = 24usize;
    let aligned_payload = (payload.len() + 7) & !7;
    let total = hdr_sz + aligned_payload;
    if st.used_bytes.saturating_add(total) > st.max_bytes {
        return DMUS_E_BUFFER_FULL;
    }
    if st.used_bytes == 0 {
        st.start_time = rt;
    }
    let delta = rt.saturating_sub(st.start_time);
    if rt > st.last_event_time {
        st.last_event_time = rt;
    }
    let off = st.used_bytes;
    st.data[off..off + total].fill(0);
    st.data[off..off + 4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    st.data[off + 4..off + 8].copy_from_slice(&channel_group.to_le_bytes());
    st.data[off + 8..off + 16].copy_from_slice(&delta.to_le_bytes());
    st.data[off + 16..off + 20].copy_from_slice(&flags.to_le_bytes());
    st.data[off + 24..off + 24 + payload.len()].copy_from_slice(payload);
    st.used_bytes += total;
    S_OK
}

unsafe extern "win64" fn buf_pack_structured(
    this: *mut ComObj<Mutex<BufferInner>>,
    rt: i64,
    dw_channel_group: u32,
    dw_channel_message: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let bytes = dw_channel_message.to_le_bytes();
    pack_event(&mut st, rt, dw_channel_group, &bytes, 1) // DMUS_EVENT_STRUCTURED
}

unsafe extern "win64" fn buf_pack_unstructured(
    this: *mut ComObj<Mutex<BufferInner>>,
    rt: i64,
    dw_channel_group: u32,
    cb: u32,
    lpb: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lpb.is_null() && cb > 0 {
        return E_POINTER;
    }
    let mut payload = vec![0u8; cb as usize];
    if cb > 0 {
        ptr::copy_nonoverlapping(lpb, payload.as_mut_ptr(), cb as usize);
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    pack_event(&mut st, rt, dw_channel_group, &payload, 0)
}

unsafe extern "win64" fn buf_reset_read_ptr(this: *mut ComObj<Mutex<BufferInner>>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.read_pos = 0;
    S_OK
}

unsafe extern "win64" fn buf_get_next_event(
    this: *mut ComObj<Mutex<BufferInner>>,
    prt: *mut i64,
    pdw_channel_group: *mut u32,
    pdw_length: *mut u32,
    pp_data: *mut *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.read_pos + 24 > st.used_bytes {
        return S_FALSE;
    }
    let off = st.read_pos;
    let cb = u32::from_le_bytes(st.data[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
    let group = u32::from_le_bytes(st.data[off + 4..off + 8].try_into().unwrap_or([0; 4]));
    let delta = i64::from_le_bytes(st.data[off + 8..off + 16].try_into().unwrap_or([0; 8]));
    let aligned = (cb + 7) & !7;
    if off + 24 + aligned > st.used_bytes {
        return S_FALSE;
    }
    if !prt.is_null() {
        ptr::write_unaligned(prt, st.start_time.saturating_add(delta));
    }
    if !pdw_channel_group.is_null() {
        ptr::write_unaligned(pdw_channel_group, group);
    }
    if !pdw_length.is_null() {
        ptr::write_unaligned(pdw_length, cb as u32);
    }
    if !pp_data.is_null() {
        let p = st.data.as_mut_ptr().add(off + 24);
        ptr::write_unaligned(pp_data, p);
    }
    st.read_pos = off + 24 + aligned;
    S_OK
}

unsafe extern "win64" fn buf_get_raw_buffer_ptr(
    this: *mut ComObj<Mutex<BufferInner>>,
    pp_data: *mut *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_data.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pp_data, st.data.as_mut_ptr());
    S_OK
}

unsafe extern "win64" fn buf_get_start_time(
    this: *mut ComObj<Mutex<BufferInner>>,
    prt: *mut i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if prt.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(prt, st.start_time);
    S_OK
}

unsafe extern "win64" fn buf_get_used_bytes(
    this: *mut ComObj<Mutex<BufferInner>>,
    pcb: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pcb, st.used_bytes as u32);
    S_OK
}

unsafe extern "win64" fn buf_get_max_bytes(
    this: *mut ComObj<Mutex<BufferInner>>,
    pcb: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pcb, st.max_bytes as u32);
    S_OK
}

unsafe extern "win64" fn buf_get_buffer_format(
    this: *mut ComObj<Mutex<BufferInner>>,
    p_guid: *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_guid.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(p_guid, st.format);
    S_OK
}

unsafe extern "win64" fn buf_set_start_time(
    this: *mut ComObj<Mutex<BufferInner>>,
    rt: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.start_time = rt;
    S_OK
}

unsafe extern "win64" fn buf_set_used_bytes(
    this: *mut ComObj<Mutex<BufferInner>>,
    cb: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if cb as usize > st.max_bytes {
        return DMUS_E_BUFFER_FULL;
    }
    st.used_bytes = cb as usize;
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicDownload / IDirectMusicInstrument / IDirectMusicDownloadedInstrument
// ---------------------------------------------------------------------------

struct DownloadInner {
    data: Vec<u8>,
}

static DOWNLOAD_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn download_vtbl() -> *const usize {
    register_vtable_once(&DOWNLOAD_VTBL, || {
        [
            dl_qi as *const () as usize,
            com_add_ref::<Mutex<DownloadInner>> as *const () as usize,
            com_release::<Mutex<DownloadInner>> as *const () as usize,
            dl_get_buffer as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn dl_qi(
    this: *mut ComObj<Mutex<DownloadInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicDownload])
}

unsafe extern "win64" fn dl_get_buffer(
    this: *mut ComObj<Mutex<DownloadInner>>,
    ppv_buffer: *mut *mut c_void,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ppv_buffer.is_null() || pdw_size.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(ppv_buffer, st.data.as_mut_ptr() as *mut c_void);
    ptr::write_unaligned(pdw_size, st.data.len() as u32);
    S_OK
}

struct InstrumentInner {
    patch: u32,
    _name: String,
}

static INSTRUMENT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn instrument_vtbl() -> *const usize {
    register_vtable_once(&INSTRUMENT_VTBL, || {
        [
            inst_qi as *const () as usize,
            com_add_ref::<Mutex<InstrumentInner>> as *const () as usize,
            com_release::<Mutex<InstrumentInner>> as *const () as usize,
            inst_get_patch as *const () as usize,
            inst_set_patch as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn inst_qi(
    this: *mut ComObj<Mutex<InstrumentInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicInstrument])
}

unsafe extern "win64" fn inst_get_patch(
    this: *mut ComObj<Mutex<InstrumentInner>>,
    pdw_patch: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_patch.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pdw_patch, st.patch);
    S_OK
}

unsafe extern "win64" fn inst_set_patch(
    this: *mut ComObj<Mutex<InstrumentInner>>,
    dw_patch: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.patch = dw_patch;
    S_OK
}

struct DownloadedInstInner {
    _patch: u32,
}

static DL_INST_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

fn dl_inst_vtbl() -> *const usize {
    register_vtable_once(&DL_INST_VTBL, || {
        [
            dl_inst_qi as *const () as usize,
            com_add_ref::<DownloadedInstInner> as *const () as usize,
            com_release::<DownloadedInstInner> as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn dl_inst_qi(
    this: *mut ComObj<DownloadedInstInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicDownloadedInstrument])
}

// ---------------------------------------------------------------------------
// IDirectMusicPort + IDirectMusicPortDownload + IDirectMusicThru
// ---------------------------------------------------------------------------

struct PortState {
    active: bool,
    channel_groups: u32,
    channels: u32,
    sample_rate: u32,
    latency_clock: usize,
    dsound: usize,
    dsbuffer: usize,
    next_dl_id: u32,
    priorities: HashMap<(u32, u32), u32>,
    downloads: HashMap<u32, usize>,
}

impl Drop for PortState {
    fn drop(&mut self) {
        let lc = self.latency_clock as *mut c_void;
        let ds = self.dsound as *mut c_void;
        let dsb = self.dsbuffer as *mut c_void;
        let dls: Vec<*mut c_void> = self.downloads.drain().map(|(_, p)| p as *mut c_void).collect();
        self.latency_clock = 0;
        self.dsound = 0;
        self.dsbuffer = 0;
        unsafe {
            safe_com_release(lc);
            safe_com_release(ds);
            safe_com_release(dsb);
            for p in dls {
                safe_com_release(p);
            }
        }
    }
}

#[repr(C)]
struct DmPortObj {
    vtbl_port: *const usize,
    vtbl_dl: *const usize,
    vtbl_thru: *const usize,
    refs: AtomicU32,
    state: Mutex<PortState>,
}

static PORT_VTBL: OnceLock<[usize; 20]> = OnceLock::new();
static PORT_DL_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static PORT_THRU_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn port_vtbl() -> *const usize {
    PORT_VTBL
        .get_or_init(|| {
            register_vtable([
                port_qi as *const () as usize,
                port_add_ref as *const () as usize,
                port_release as *const () as usize,
                port_play_buffer as *const () as usize,
                port_set_read_notification_handle as *const () as usize,
                port_read as *const () as usize,
                port_download_instrument as *const () as usize,
                port_unload_instrument as *const () as usize,
                port_get_latency_clock as *const () as usize,
                port_get_running_stats as *const () as usize,
                port_compact as *const () as usize,
                port_get_caps as *const () as usize,
                port_device_io_control as *const () as usize,
                port_set_num_channel_groups as *const () as usize,
                port_get_num_channel_groups as *const () as usize,
                port_activate as *const () as usize,
                port_set_channel_priority as *const () as usize,
                port_get_channel_priority as *const () as usize,
                port_set_direct_sound as *const () as usize,
                port_get_format as *const () as usize,
            ])
        })
        .as_ptr()
}

fn port_dl_vtbl() -> *const usize {
    PORT_DL_VTBL
        .get_or_init(|| {
            register_vtable([
                port_dl_qi as *const () as usize,
                port_dl_add_ref as *const () as usize,
                port_dl_release as *const () as usize,
                port_dl_get_buffer as *const () as usize,
                port_dl_allocate_buffer as *const () as usize,
                port_dl_get_dl_id as *const () as usize,
                port_dl_get_append as *const () as usize,
                port_dl_download as *const () as usize,
                port_dl_unload as *const () as usize,
            ])
        })
        .as_ptr()
}

fn port_thru_vtbl() -> *const usize {
    PORT_THRU_VTBL
        .get_or_init(|| {
            register_vtable([
                port_thru_qi as *const () as usize,
                port_thru_add_ref as *const () as usize,
                port_thru_release as *const () as usize,
                port_thru_channel as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) fn create_default_port(params: Option<&DmusPortParams8>) -> *mut c_void {
    let cg = params.map(|p| p.dw_channel_groups).filter(|&v| v > 0).unwrap_or(1);
    let ch = params.map(|p| p.dw_audio_channels).filter(|&v| v == 1 || v == 2).unwrap_or(2);
    let sr = params.map(|p| p.dw_sample_rate).filter(|&v| v >= 8_000).unwrap_or(44_100);
    let obj = Box::into_raw(Box::new(DmPortObj {
        vtbl_port: port_vtbl(),
        vtbl_dl: port_dl_vtbl(),
        vtbl_thru: port_thru_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(PortState {
            active: false,
            channel_groups: cg,
            channels: ch,
            sample_rate: sr,
            latency_clock: create_reference_clock() as usize,
            dsound: 0,
            dsbuffer: 0,
            next_dl_id: 1,
            priorities: HashMap::new(),
            downloads: HashMap::new(),
        }),
    }));
    obj as *mut c_void
}

unsafe fn port_from_dl(p: *mut c_void) -> *mut DmPortObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmPortObj, vtbl_dl)) as *mut DmPortObj
}

unsafe fn port_from_thru(p: *mut c_void) -> *mut DmPortObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmPortObj, vtbl_thru)) as *mut DmPortObj
}

unsafe extern "win64" fn port_qi(
    this: *mut DmPortObj,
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
    if iid == IID_IUnknown || iid == IID_IDirectMusicPort {
        port_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicPortDownload {
        port_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dl as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicThru {
        port_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_thru as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn port_add_ref(this: *mut DmPortObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn port_release(this: *mut DmPortObj) -> u32 {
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

unsafe extern "win64" fn port_play_buffer(this: *mut DmPortObj, p_buffer: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_buffer.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn port_set_read_notification_handle(
    this: *mut DmPortObj,
    _h_event: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn port_read(this: *mut DmPortObj, _p_buffer: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn port_download_instrument(
    this: *mut DmPortObj,
    p_instrument: *mut c_void,
    pp_downloaded: *mut *mut c_void,
    _p_note_ranges: *mut c_void,
    _dw_num_note_ranges: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_instrument.is_null() || pp_downloaded.is_null() {
        return E_POINTER;
    }
    let obj = ComObj::new(dl_inst_vtbl(), DownloadedInstInner { _patch: 0 }) as *mut c_void;
    ptr::write_unaligned(pp_downloaded, obj);
    S_OK
}

unsafe extern "win64" fn port_unload_instrument(
    this: *mut DmPortObj,
    p_downloaded: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_downloaded.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn port_get_latency_clock(
    this: *mut DmPortObj,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_clock.is_null() {
        return E_POINTER;
    }
    let clk = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.latency_clock as *mut c_void
    };
    safe_com_addref(clk);
    ptr::write_unaligned(pp_clock, clk);
    S_OK
}

unsafe extern "win64" fn port_get_running_stats(
    this: *mut DmPortObj,
    p_stats: *mut DmusSynthStats8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_stats.is_null() {
        return E_POINTER;
    }
    let sz = ptr::read_unaligned(p_stats as *const u32) as usize;
    if sz < 32 {
        return E_INVALIDARG;
    }
    let stats = DmusSynthStats8 {
        dw_size: sz as u32,
        dw_valid_stats: 0x3F,
        dw_free_memory: 32 * 1024 * 1024,
        ..Default::default()
    };
    ptr::copy_nonoverlapping(
        &stats as *const DmusSynthStats8 as *const u8,
        p_stats as *mut u8,
        sz.min(std::mem::size_of::<DmusSynthStats8>()),
    );
    S_OK
}

unsafe extern "win64" fn port_compact(this: *mut DmPortObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn port_get_caps(this: *mut DmPortObj, p_caps: *mut DmusPortCaps) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_caps.is_null() {
        return E_POINTER;
    }
    let full = std::mem::size_of::<DmusPortCaps>();
    let sz = ptr::read_unaligned(p_caps as *const u32) as usize;
    if sz < full {
        return E_INVALIDARG;
    }
    let caps = fill_synth_port_caps();
    ptr::copy_nonoverlapping(&caps as *const DmusPortCaps as *const u8, p_caps as *mut u8, full);
    S_OK
}

unsafe extern "win64" fn port_device_io_control(
    this: *mut DmPortObj,
    _dw_io_control_code: u32,
    _lp_in_buffer: *mut c_void,
    _n_in_buffer_size: u32,
    _lp_out_buffer: *mut c_void,
    _n_out_buffer_size: u32,
    _lp_bytes_returned: *mut u32,
    _lp_overlapped: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn port_set_num_channel_groups(
    this: *mut DmPortObj,
    dw_groups: u32,
) -> HRESULT {
    if this.is_null() || dw_groups == 0 || dw_groups > 1000 {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.channel_groups = dw_groups;
    S_OK
}

unsafe extern "win64" fn port_get_num_channel_groups(
    this: *mut DmPortObj,
    pdw_groups: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_groups.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pdw_groups, st.channel_groups);
    S_OK
}

unsafe extern "win64" fn port_activate(this: *mut DmPortObj, f_active: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let next = f_active != 0;
    if st.active == next {
        return S_FALSE;
    }
    st.active = next;
    S_OK
}

unsafe extern "win64" fn port_set_channel_priority(
    this: *mut DmPortObj,
    dw_cg: u32,
    dw_ch: u32,
    dw_prio: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.priorities.insert((dw_cg, dw_ch), dw_prio);
    S_OK
}

unsafe extern "win64" fn port_get_channel_priority(
    this: *mut DmPortObj,
    dw_cg: u32,
    dw_ch: u32,
    pdw_prio: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_prio.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pdw_prio, st.priorities.get(&(dw_cg, dw_ch)).copied().unwrap_or(0x8000_0000));
    S_OK
}

unsafe extern "win64" fn port_set_direct_sound(
    this: *mut DmPortObj,
    p_dsound: *mut c_void,
    p_dsbuffer: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    safe_com_addref(p_dsound);
    safe_com_addref(p_dsbuffer);
    let (old_ds, old_dsb) = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = (st.dsound as *mut c_void, st.dsbuffer as *mut c_void);
        st.dsound = p_dsound as usize;
        st.dsbuffer = p_dsbuffer as usize;
        prev
    };
    safe_com_release(old_ds);
    safe_com_release(old_dsb);
    S_OK
}

unsafe extern "win64" fn port_get_format(
    this: *mut DmPortObj,
    p_wfx: *mut u8,
    pdw_wfx_size: *mut u32,
    pdw_buf_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_wfx_size.is_null() || pdw_buf_size.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let needed = 18u32;
    ptr::write_unaligned(pdw_buf_size, st.sample_rate * st.channels * 2 * 2);
    if p_wfx.is_null() {
        ptr::write_unaligned(pdw_wfx_size, needed);
        return S_OK;
    }
    let avail = ptr::read_unaligned(pdw_wfx_size);
    if avail < needed {
        ptr::write_unaligned(pdw_wfx_size, needed);
        return E_INVALIDARG;
    }
    let block_align = (st.channels as u16) * 2;
    let avg_bytes = st.sample_rate * (block_align as u32);
    let mut raw = [0u8; 18];
    raw[0..2].copy_from_slice(&1u16.to_le_bytes());
    raw[2..4].copy_from_slice(&(st.channels as u16).to_le_bytes());
    raw[4..8].copy_from_slice(&st.sample_rate.to_le_bytes());
    raw[8..12].copy_from_slice(&avg_bytes.to_le_bytes());
    raw[12..14].copy_from_slice(&block_align.to_le_bytes());
    raw[14..16].copy_from_slice(&16u16.to_le_bytes());
    ptr::copy_nonoverlapping(raw.as_ptr(), p_wfx, 18);
    ptr::write_unaligned(pdw_wfx_size, needed);
    S_OK
}

// IDirectMusicPortDownload
unsafe extern "win64" fn port_dl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    port_qi(port_from_dl(this), riid, ppv)
}

unsafe extern "win64" fn port_dl_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { port_add_ref(port_from_dl(this)) }
}

unsafe extern "win64" fn port_dl_release(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { port_release(port_from_dl(this)) }
}

unsafe extern "win64" fn port_dl_get_buffer(
    this: *mut c_void,
    dw_dl_id: u32,
    pp_dl: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_dl.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_dl);
    let obj = port_from_dl(this);
    let found = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.downloads.get(&dw_dl_id).copied().map(|p| p as *mut c_void)
    };
    if let Some(p) = found {
        safe_com_addref(p);
        ptr::write_unaligned(pp_dl, p);
        S_OK
    } else {
        DMUS_E_INVALID_DOWNLOADID
    }
}

unsafe extern "win64" fn port_dl_allocate_buffer(
    this: *mut c_void,
    dw_size: u32,
    pp_dl: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_dl.is_null() {
        return E_POINTER;
    }
    if dw_size == 0 || dw_size > 64 * 1024 * 1024 {
        return E_INVALIDARG;
    }
    let dl = ComObj::new(
        download_vtbl(),
        Mutex::new(DownloadInner { data: vec![0u8; dw_size as usize] }),
    ) as *mut c_void;
    ptr::write_unaligned(pp_dl, dl);
    S_OK
}

unsafe extern "win64" fn port_dl_get_dl_id(
    this: *mut c_void,
    pdw_start: *mut u32,
    dw_count: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_start.is_null() {
        return E_POINTER;
    }
    if dw_count == 0 {
        return E_INVALIDARG;
    }
    let obj = port_from_dl(this);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let start = st.next_dl_id;
    st.next_dl_id = st.next_dl_id.wrapping_add(dw_count).max(1);
    ptr::write_unaligned(pdw_start, start);
    S_OK
}

unsafe extern "win64" fn port_dl_get_append(this: *mut c_void, pdw_append: *mut u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_append.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pdw_append, 2);
    S_OK
}

unsafe extern "win64" fn port_dl_download(this: *mut c_void, p_dl: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_dl.is_null() {
        return E_POINTER;
    }
    let obj = port_from_dl(this);
    safe_com_addref(p_dl);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_dl_id;
    st.next_dl_id = st.next_dl_id.wrapping_add(1).max(1);
    st.downloads.insert(id, p_dl as usize);
    S_OK
}

unsafe extern "win64" fn port_dl_unload(this: *mut c_void, p_dl: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_dl.is_null() {
        return E_POINTER;
    }
    let obj = port_from_dl(this);
    let removed = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let key = st.downloads.iter().find(|&(_, &v)| v == p_dl as usize).map(|(&k, _)| k);
        key.and_then(|k| st.downloads.remove(&k)).map(|v| v as *mut c_void)
    };
    if let Some(p) = removed {
        safe_com_release(p);
    }
    S_OK
}

// IDirectMusicThru
unsafe extern "win64" fn port_thru_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    port_qi(port_from_thru(this), riid, ppv)
}

unsafe extern "win64" fn port_thru_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { port_add_ref(port_from_thru(this)) }
}

unsafe extern "win64" fn port_thru_release(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { port_release(port_from_thru(this)) }
}

unsafe extern "win64" fn port_thru_channel(
    this: *mut c_void,
    _src_cg: u32,
    _src_ch: u32,
    _dst_cg: u32,
    _dst_ch: u32,
    _dst_port: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusic8 implementation (13 slots)
// ---------------------------------------------------------------------------

struct DirectMusicInner {
    master_clock_guid: Guid,
    master_clock: Arc<ComPtr>,
    dsound: usize,
    active: bool,
}

impl Drop for DirectMusicInner {
    fn drop(&mut self) {
        let ds = self.dsound as *mut c_void;
        self.dsound = 0;
        unsafe {
            safe_com_release(ds);
        }
    }
}

static DM_VTBL: OnceLock<[usize; 13]> = OnceLock::new();

fn dm_vtbl() -> *const usize {
    register_vtable_once(&DM_VTBL, || {
        [
            dm_qi as *const () as usize,
            com_add_ref::<Mutex<DirectMusicInner>> as *const () as usize,
            com_release::<Mutex<DirectMusicInner>> as *const () as usize,
            dm_enum_port as *const () as usize,
            dm_create_music_buffer as *const () as usize,
            dm_create_port as *const () as usize,
            dm_enum_master_clock as *const () as usize,
            dm_get_master_clock as *const () as usize,
            dm_set_master_clock as *const () as usize,
            dm_activate as *const () as usize,
            dm_get_default_port as *const () as usize,
            dm_set_direct_sound as *const () as usize,
            dm_set_external_master_clock as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_dmusic_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let inner = Mutex::new(DirectMusicInner {
        master_clock_guid: GUID_SystemClock,
        master_clock: Arc::new(ComPtr::from_raw(create_reference_clock()).expect("native clock")),
        dsound: 0,
        active: false,
    });
    let obj = ComObj::new(dm_vtbl(), inner);
    let hr = dm_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

unsafe extern "win64" fn dm_qi(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusic, IID_IDirectMusic2, IID_IDirectMusic8])
}

unsafe extern "win64" fn dm_enum_port(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    dw_index: u32,
    p_port_caps: *mut DmusPortCaps,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_port_caps.is_null() {
        return E_POINTER;
    }
    if dw_index > 0 {
        return S_FALSE;
    }
    let full = std::mem::size_of::<DmusPortCaps>();
    let sz = ptr::read_unaligned(p_port_caps as *const u32) as usize;
    if sz < full {
        return E_INVALIDARG;
    }
    let caps = fill_synth_port_caps();
    ptr::copy_nonoverlapping(&caps as *const DmusPortCaps as *const u8, p_port_caps as *mut u8, full);
    S_OK
}

unsafe extern "win64" fn dm_create_music_buffer(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    p_buffer_desc: *const DmusBufferDesc,
    pp_buffer: *mut *mut c_void,
    p_unk_outer: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_buffer.is_null() || p_buffer_desc.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_buffer);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let desc = ptr::read_unaligned(p_buffer_desc);
    let fmt = if desc.guid_buffer_format == Guid::ZERO {
        GUID_KSDATAFORMAT_SUBTYPE_MIDI
    } else {
        desc.guid_buffer_format
    };
    let cap = if desc.cb_buffer == 0 { 1024 } else { desc.cb_buffer as usize };
    ptr::write_unaligned(pp_buffer, create_buffer(fmt, cap));
    S_OK
}

unsafe extern "win64" fn dm_create_port(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    rclsid_port: *const Guid,
    p_port_params: *mut DmusPortParams8,
    pp_port: *mut *mut c_void,
    p_unk_outer: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_port.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_port);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let req = read_guid(rclsid_port).unwrap_or(Guid::ZERO);
    if req != Guid::ZERO && req != CLSID_DirectMusicSynth {
        return DMUS_E_NOT_FOUND;
    }
    let params = if !p_port_params.is_null() {
        let mut p = DmusPortParams8::default();
        let sz = ptr::read_unaligned(p_port_params as *const u32) as usize;
        let n = sz.min(std::mem::size_of::<DmusPortParams8>());
        if n >= 8 {
            ptr::copy_nonoverlapping(
                p_port_params as *const u8,
                &mut p as *mut DmusPortParams8 as *mut u8,
                n,
            );
            Some(p)
        } else {
            None
        }
    } else {
        None
    };
    ptr::write_unaligned(pp_port, create_default_port(params.as_ref()));
    S_OK
}

const GUID_DirectSoundClock: Guid = crate::com::guid("58d58420-71b4-11d1-a74c-0000f875ac12");

unsafe extern "win64" fn dm_enum_master_clock(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    dw_index: u32,
    lp_clock_info: *mut DmusClockInfo8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lp_clock_info.is_null() {
        return E_INVALIDARG;
    }
    let (guid, name) = match dw_index {
        0 => (GUID_SystemClock, "System Clock"),
        1 => (GUID_DirectSoundClock, "DirectSound Clock"),
        _ => return S_FALSE,
    };
    let sz = ptr::read_unaligned(lp_clock_info as *const u32) as usize;
    let full = std::mem::size_of::<DmusClockInfo8>();
    let legacy = std::mem::offset_of!(DmusClockInfo8, dw_flags);
    if sz != legacy && sz < full {
        return E_INVALIDARG;
    }
    let mut info = DmusClockInfo8 {
        dw_size: sz as u32,
        ct_type: 0, // DMUS_CLOCK_SYSTEM
        guid_clock: guid,
        wsz_description: [0; 128],
        dw_flags: 0,
    };
    write_wstr_slice(&mut info.wsz_description, name);
    ptr::copy_nonoverlapping(
        &info as *const DmusClockInfo8 as *const u8,
        lp_clock_info as *mut u8,
        sz.min(full),
    );
    S_OK
}

unsafe extern "win64" fn dm_get_master_clock(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    pguid_clock: *mut Guid,
    pp_ref_clock: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (g, clk) = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        (st.master_clock_guid, st.master_clock.clone())
    };
    if !pguid_clock.is_null() {
        write_guid(pguid_clock, g);
    }
    if !pp_ref_clock.is_null() {
        // Pin the clock across a concurrent SetExternalMasterClock without
        // invoking guest AddRef under the DirectMusic lock.
        safe_com_addref(clk.as_ptr());
        ptr::write_unaligned(pp_ref_clock, clk.as_ptr());
    }
    S_OK
}

unsafe extern "win64" fn dm_set_master_clock(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    rguid_clock: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(rguid_clock) else {
        return E_POINTER;
    };
    if g != GUID_SystemClock {
        // Enumerator metadata alone does not supply a DirectSound clock.
        return if g == GUID_DirectSoundClock { DMUS_E_NO_MASTER_CLOCK } else { DMUS_E_NOT_FOUND };
    }
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.master_clock_guid == g { return S_OK; }
        let Some(clock) = ComPtr::from_raw(create_reference_clock()) else { return E_OUTOFMEMORY; };
        st.master_clock_guid = g;
        std::mem::replace(&mut st.master_clock, Arc::new(clock))
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn dm_activate(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    f_enable: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active = f_enable != 0;
    S_OK
}

unsafe extern "win64" fn dm_get_default_port(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    pguid_port: *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pguid_port.is_null() {
        return E_POINTER;
    }
    write_guid(pguid_port, CLSID_DirectMusicSynth);
    S_OK
}

unsafe extern "win64" fn dm_set_direct_sound(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    p_dsound: *mut c_void,
    _hwnd: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    safe_com_addref(p_dsound);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.dsound as *mut c_void;
        st.dsound = p_dsound as usize;
        prev
    };
    safe_com_release(old);
    S_OK
}

unsafe extern "win64" fn dm_set_external_master_clock(
    this: *mut ComObj<Mutex<DirectMusicInner>>,
    p_clock: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(clock) = ComPtr::retain(p_clock) else { return E_POINTER; };
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.master_clock_guid = Guid::ZERO;
        std::mem::replace(&mut st.master_clock, Arc::new(clock))
    };
    drop(old);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicCollection + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct CollectionState {
    meta: DmObjMeta,
    instruments: Vec<(u32, String)>,
}

#[repr(C)]
struct DmCollectionObj {
    vtbl_col: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<CollectionState>,
}

static COL_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static COL_DMOBJ_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static COL_PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn col_vtbl() -> *const usize {
    COL_VTBL
        .get_or_init(|| {
            register_vtable([
                col_qi as *const () as usize,
                col_add_ref as *const () as usize,
                col_release as *const () as usize,
                col_get_instrument as *const () as usize,
                col_enum_instrument as *const () as usize,
            ])
        })
        .as_ptr()
}

fn col_dmobj_vtbl() -> *const usize {
    COL_DMOBJ_VTBL
        .get_or_init(|| {
            register_vtable([
                col_dm_qi as *const () as usize,
                col_dm_add_ref as *const () as usize,
                col_dm_release as *const () as usize,
                col_dm_get_desc as *const () as usize,
                col_dm_set_desc as *const () as usize,
                col_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn col_persist_vtbl() -> *const usize {
    COL_PERSIST_VTBL
        .get_or_init(|| {
            register_vtable([
                col_ps_qi as *const () as usize,
                col_ps_add_ref as *const () as usize,
                col_ps_release as *const () as usize,
                col_ps_get_class_id as *const () as usize,
                col_ps_is_dirty as *const () as usize,
                col_ps_load as *const () as usize,
                col_ps_save as *const () as usize,
                col_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

fn default_gm_instruments() -> Vec<(u32, String)> {
    const NAMES: [&str; 16] = [
        "Acoustic Grand Piano", "Bright Acoustic Piano", "Electric Grand Piano", "Honky-tonk Piano",
        "Electric Piano 1", "Electric Piano 2", "Harpsichord", "Clavinet",
        "Celesta", "Glockenspiel", "Music Box", "Vibraphone",
        "Marimba", "Xylophone", "Tubular Bells", "Dulcimer",
    ];
    (0..128u32)
        .map(|p| {
            let name = if (p as usize) < NAMES.len() {
                NAMES[p as usize].to_string()
            } else {
                format!("GM Instrument {p}")
            };
            (p, name)
        })
        .collect()
}

pub(crate) unsafe fn create_collection_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmCollectionObj {
        vtbl_col: col_vtbl(),
        vtbl_dmobj: col_dmobj_vtbl(),
        vtbl_persist: col_persist_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(CollectionState {
            meta: DmObjMeta::new(CLSID_DirectMusicCollection),
            instruments: default_gm_instruments(),
        }),
    }));
    let hr = col_qi(obj, riid, ppv);
    col_release(obj);
    hr
}

unsafe fn col_from_dm(p: *mut c_void) -> *mut DmCollectionObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmCollectionObj, vtbl_dmobj)) as *mut DmCollectionObj
}

unsafe fn col_from_ps(p: *mut c_void) -> *mut DmCollectionObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmCollectionObj, vtbl_persist)) as *mut DmCollectionObj
}

unsafe extern "win64" fn col_qi(
    this: *mut DmCollectionObj,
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
    if iid == IID_IUnknown || iid == IID_IDirectMusicCollection {
        col_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        col_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        col_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn col_add_ref(this: *mut DmCollectionObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn col_release(this: *mut DmCollectionObj) -> u32 {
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

unsafe extern "win64" fn col_get_instrument(
    this: *mut DmCollectionObj,
    dw_patch: u32,
    pp_instrument: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_instrument.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_instrument);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let name = st
        .instruments
        .iter()
        .find(|(p, _)| *p == (dw_patch & 0x7F) || *p == dw_patch)
        .map(|(_, n)| n.clone());
    let Some(name) = name else {
        return DMUS_E_INVALIDPATCH;
    };
    let inst = ComObj::new(
        instrument_vtbl(),
        Mutex::new(InstrumentInner { patch: dw_patch, _name: name }),
    ) as *mut c_void;
    ptr::write_unaligned(pp_instrument, inst);
    S_OK
}

unsafe extern "win64" fn col_enum_instrument(
    this: *mut DmCollectionObj,
    dw_index: u32,
    pdw_patch: *mut u32,
    pwsz_name: *mut u16,
    dw_name_len: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_patch.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((patch, name)) = st.instruments.get(dw_index as usize) else {
        return S_FALSE;
    };
    ptr::write_unaligned(pdw_patch, *patch);
    if !pwsz_name.is_null() && dw_name_len > 0 {
        return write_wstr_ptr(pwsz_name, dw_name_len as usize, name);
    }
    S_OK
}

unsafe extern "win64" fn col_dm_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { col_qi(col_from_dm(this), riid, ppv) }
}
unsafe extern "win64" fn col_dm_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { col_add_ref(col_from_dm(this)) }
}
unsafe extern "win64" fn col_dm_release(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { col_release(col_from_dm(this)) }
}
unsafe extern "win64" fn col_dm_get_desc(this: *mut c_void, p: *mut DmusObjectDesc) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let obj = col_from_dm(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.meta.get_descriptor(p)
}
unsafe extern "win64" fn col_dm_set_desc(this: *mut c_void, p: *const DmusObjectDesc) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let obj = col_from_dm(this);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.meta.set_descriptor(p)
}
unsafe extern "win64" fn col_dm_parse_desc(this: *mut c_void, stm: *mut c_void, p: *mut DmusObjectDesc) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicCollection, stm, p)
}

unsafe extern "win64" fn col_ps_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { col_qi(col_from_ps(this), riid, ppv) }
}
unsafe extern "win64" fn col_ps_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { col_add_ref(col_from_ps(this)) }
}
unsafe extern "win64" fn col_ps_release(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { col_release(col_from_ps(this)) }
}
unsafe extern "win64" fn col_ps_get_class_id(this: *mut c_void, p_clsid: *mut Guid) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_clsid.is_null() { return E_POINTER; }
    write_guid(p_clsid, CLSID_DirectMusicCollection);
    S_OK
}
unsafe extern "win64" fn col_ps_is_dirty(this: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let obj = col_from_ps(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn col_ps_load(this: *mut c_void, p_stm: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(p_stm) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let obj = col_from_ps(this);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn col_ps_save(this: *mut c_void, p_stm: *mut c_void, f_clear: i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let obj = col_from_ps(this);
    let bytes = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if f_clear != 0 {
            st.meta.dirty = false;
        }
        st.meta.raw_data.clone()
    };
    write_istream_all(p_stm, &bytes)
}
unsafe extern "win64" fn col_ps_get_size_max(this: *mut c_void, pcb: *mut u64) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let obj = col_from_ps(this);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(pcb, st.meta.raw_data.len() as u64);
    S_OK
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

unsafe fn create_instance(clsid: Guid, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if clsid == CLSID_DirectMusic {
        create_dmusic_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicCollection {
        create_collection_qi(riid, ppv)
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    dmus_get_class_object(
        rclsid,
        riid,
        ppv,
        &[CLSID_DirectMusic, CLSID_DirectMusicCollection],
        create_instance,
    )
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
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
    use crate::com::{com_call_release, IID_IClassFactory};
    use crate::misc::dmusic::common::call_slot;

    #[test]
    fn master_clock_uses_qpc_and_enumerates_clockinfo7_and_8() {
        unsafe {
            let mut raw = ptr::null_mut();
            assert_eq!(create_dmusic_qi(&IID_IDirectMusic8, &mut raw), S_OK);
            let dm = ComPtr::from_raw(raw).unwrap();
            let this = dm.as_ptr().cast();
            assert_eq!(dm_enum_master_clock(this, 0, ptr::null_mut()), E_INVALIDARG);
            let mut data = [0xccu8; 286];
            let info = data.as_mut_ptr().add(1).cast::<DmusClockInfo8>();
            assert_eq!(std::mem::offset_of!(DmusClockInfo8, dw_flags), 280);
            assert_eq!(std::mem::size_of::<DmusClockInfo8>(), 284);
            for (index, id, text) in [(0, GUID_SystemClock, "System Clock"),
                (1, GUID_DirectSoundClock, "DirectSound Clock")] {
                data.fill(0xcc);
                info.cast::<u32>().write_unaligned(280);
                assert_eq!(call_slot(dm.as_ptr(), 6, index, info as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
                let value = info.read_unaligned();
                assert_eq!(value.guid_clock, id);
                assert_eq!(value.ct_type, 0);
                assert_eq!(value.dw_flags, 0xcccc_cccc);
                let name: Vec<_> = text.encode_utf16().chain([0]).collect();
                assert_eq!(&value.wsz_description[..name.len()], &name);
                info.cast::<u32>().write_unaligned(284);
                assert_eq!(dm_enum_master_clock(this, index as u32, info), S_OK);
                assert_eq!(info.read_unaligned().dw_flags, 0);
                assert_eq!((data[0], data[285]), (0xcc, 0xcc));
            }
            info.cast::<u32>().write_unaligned(279);
            let original = data;
            assert_eq!(dm_enum_master_clock(this, 0, info), E_INVALIDARG);
            assert_eq!(dm_enum_master_clock(this, 2, info), S_FALSE);
            assert_eq!(data, original);

            let mut guid = Guid::ZERO;
            assert_eq!(dm_get_master_clock(this, &mut guid, &mut raw), S_OK);
            assert_eq!(guid, GUID_SystemClock);
            let clock = ComPtr::from_raw(raw).unwrap();
            assert_eq!(dm_set_master_clock(this, &Guid::ZERO), DMUS_E_NOT_FOUND);
            assert_eq!(dm_set_master_clock(this, &GUID_DirectSoundClock), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!(dm_get_master_clock(this, ptr::null_mut(), &mut raw), S_OK);
            assert_eq!(raw, clock.as_ptr());
            com_call_release(raw);

            let time = data.as_mut_ptr().add(1).cast::<i64>();
            let before = crate::kernel32::time::interrupt_time_100ns() as i64;
            assert_eq!(call_slot(clock.as_ptr(), 3, time as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            let first = time.read_unaligned();
            let hr = call_slot(clock.as_ptr(), 3, time as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
            let second = time.read_unaligned();
            let after = crate::kernel32::time::interrupt_time_100ns() as i64;
            assert!(before <= first && first <= second && second <= after);
            assert_eq!(hr, if first == second { S_FALSE } else { S_OK });

            let external = ComPtr::from_raw(create_reference_clock()).unwrap();
            assert_eq!(dm_set_external_master_clock(this, external.as_ptr()), S_OK);
            assert_eq!(dm_get_master_clock(this, &mut guid, &mut raw), S_OK);
            assert_eq!((guid, raw), (Guid::ZERO, external.as_ptr()));
            com_call_release(raw);
            assert_eq!(dm_set_master_clock(this, &GUID_SystemClock), S_OK);
            assert_eq!(dm_get_master_clock(this, &mut guid, &mut raw), S_OK);
            assert_eq!(guid, GUID_SystemClock);
            assert_ne!(raw, external.as_ptr());
            com_call_release(raw);
        }
    }

    #[test]
    fn dmusic_ports_buffer_and_collection() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusic, &IID_IClassFactory, &mut cf), S_OK);
            let mut dm: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusic8 as *const Guid as u64, &mut dm as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            // EnumPort(0) succeeds, EnumPort(1) -> S_FALSE
            let mut caps: DmusPortCaps = std::mem::zeroed();
            caps.dw_size = std::mem::size_of::<DmusPortCaps>() as u32;
            assert_eq!(call_slot(dm, 3, 0, &mut caps as *mut DmusPortCaps as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(caps.guid_port, CLSID_DirectMusicSynth);
            assert_eq!(call_slot(dm, 3, 1, &mut caps as *mut DmusPortCaps as u64, 0, 0, 0, 0, 0) as HRESULT, S_FALSE);

            // CreateMusicBuffer + PackStructured + GetNextEvent
            let bdesc = DmusBufferDesc {
                dw_size: std::mem::size_of::<DmusBufferDesc>() as u32,
                dw_flags: 0,
                guid_buffer_format: Guid::ZERO,
                cb_buffer: 512,
            };
            let mut buf: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(dm, 4, &bdesc as *const DmusBufferDesc as u64, &mut buf as *mut *mut c_void as u64, 0, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert_eq!(call_slot(buf, 5, 1000, 1, 0x0040_3C90, 0, 0, 0, 0) as HRESULT, S_OK);
            let mut rt = 0i64;
            let mut cg = 0u32;
            let mut len = 0u32;
            let mut pdata: *mut u8 = ptr::null_mut();
            assert_eq!(
                call_slot(buf, 8, &mut rt as *mut i64 as u64, &mut cg as *mut u32 as u64, &mut len as *mut u32 as u64, &mut pdata as *mut *mut u8 as u64, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert_eq!((rt, cg, len), (1000, 1, 4));
            com_call_release(buf);

            // CreatePort
            let mut port: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(dm, 5, &CLSID_DirectMusicSynth as *const Guid as u64, 0, &mut port as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert_eq!(call_slot(port, 15, 1, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            com_call_release(port);
            com_call_release(dm);

            // Collection -> GetInstrument(0)
            let mut col: *mut c_void = ptr::null_mut();
            assert_eq!(create_collection_qi(&IID_IDirectMusicCollection, &mut col), S_OK);
            let mut inst: *mut c_void = ptr::null_mut();
            assert_eq!(call_slot(col, 3, 0, &mut inst as *mut *mut c_void as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            let mut patch = 99u32;
            assert_eq!(call_slot(inst, 3, &mut patch as *mut u32 as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(patch, 0);
            com_call_release(inst);
            com_call_release(col);
        }
    }
}
