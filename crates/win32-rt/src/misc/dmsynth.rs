// Ported from Wine 11.23 dlls/dmsynth/ (LGPL-2.1-or-later)
//
// DirectMusic Software Synthesizer (`dmsynth.dll`):
//   CLSID_DirectMusicSynth     -> IDirectMusicSynth8 / IDirectMusicSynth
//   CLSID_DirectMusicSynthSink -> IDirectMusicSynthSink

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, qi_helper, register_vtable_once, write_null_out, ComObj, Guid,
};
use crate::misc::dmusic::common::{
    create_reference_clock, dmus_get_class_object, safe_com_addref, safe_com_release,
    write_wstr_slice, DmusPortCaps, DmusPortParams8, DmusSynthStats8, CLSID_DirectMusicSynth,
    CLSID_DirectMusicSynthSink, DMUS_E_ALREADYCLOSED, DMUS_E_ALREADYOPEN, DMUS_E_INVALID_DOWNLOADID,
    DMUS_E_NOSYNTHSINK, DMUS_E_SYNTHACTIVE, DMUS_E_SYNTHINACTIVE, DMUS_E_SYNTHNOTCONFIGURED,
    DMUS_PC_AUDIOPATH, DMUS_PC_DIRECTSOUND, DMUS_PC_DLS, DMUS_PC_DLS2, DMUS_PC_GMINHARDWARE,
    DMUS_PC_SHAREABLE, DMUS_PC_SOFTWARESYNTH, DMUS_PC_WAVE, DMUS_PORT_CLASS_OUTPUT,
    DMUS_PORT_USER_MODE_SYNTH, IID_IDirectMusicSynth, IID_IDirectMusicSynth8,
    IID_IDirectMusicSynthSink,
};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// WAVEFORMATEX helper layout (18 bytes)
// ---------------------------------------------------------------------------

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatEx {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

// ---------------------------------------------------------------------------
// IDirectMusicSynth8 implementation
// ---------------------------------------------------------------------------

struct SynthInner {
    open: bool,
    active: bool,
    sample_rate: u32,
    channels: u32,
    voices: u32,
    channel_groups: u32,
    effects: u32,
    master_clock: usize,
    synth_sink: usize,
    next_dl_id: usize,
    downloads: HashMap<usize, usize>, // handle -> pvData
    priorities: HashMap<(u32, u32), u32>,
    active_voices: HashMap<u32, i64>,
}

impl Drop for SynthInner {
    fn drop(&mut self) {
        let clk = self.master_clock as *mut c_void;
        let sink = self.synth_sink as *mut c_void;
        self.master_clock = 0;
        self.synth_sink = 0;
        unsafe {
            safe_com_release(clk);
            safe_com_release(sink);
        }
    }
}

static SYNTH_VTBL: OnceLock<[usize; 25]> = OnceLock::new();

fn synth_vtbl() -> *const usize {
    register_vtable_once(&SYNTH_VTBL, || {
        [
            synth_qi as *const () as usize,
            com_add_ref::<Mutex<SynthInner>> as *const () as usize,
            com_release::<Mutex<SynthInner>> as *const () as usize,
            synth_open as *const () as usize,
            synth_close as *const () as usize,
            synth_set_num_channel_groups as *const () as usize,
            synth_download as *const () as usize,
            synth_unload as *const () as usize,
            synth_play_buffer as *const () as usize,
            synth_get_running_stats as *const () as usize,
            synth_get_port_caps as *const () as usize,
            synth_set_master_clock as *const () as usize,
            synth_get_latency_clock as *const () as usize,
            synth_activate as *const () as usize,
            synth_set_synth_sink as *const () as usize,
            synth_render as *const () as usize,
            synth_set_channel_priority as *const () as usize,
            synth_get_channel_priority as *const () as usize,
            synth_get_format as *const () as usize,
            synth_get_append as *const () as usize,
            synth_play_voice as *const () as usize,
            synth_stop_voice as *const () as usize,
            synth_get_voice_state as *const () as usize,
            synth_refresh as *const () as usize,
            synth_assign_channel_to_buses as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_synth_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let inner = Mutex::new(SynthInner {
        open: false,
        active: false,
        sample_rate: 44_100,
        channels: 2,
        voices: 64,
        channel_groups: 1,
        effects: 0,
        master_clock: 0,
        synth_sink: 0,
        next_dl_id: 1,
        downloads: HashMap::new(),
        priorities: HashMap::new(),
        active_voices: HashMap::new(),
    });
    let obj = ComObj::new(synth_vtbl(), inner);
    let hr = synth_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

unsafe extern "win64" fn synth_qi(
    this: *mut ComObj<Mutex<SynthInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicSynth, IID_IDirectMusicSynth8])
}

unsafe extern "win64" fn synth_open(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_port_params: *mut DmusPortParams8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.open {
        return DMUS_E_ALREADYOPEN;
    }
    if !p_port_params.is_null() {
        let mut params = DmusPortParams8::default();
        let sz = ptr::read_unaligned(p_port_params as *const u32) as usize;
        let copy_len = sz.min(std::mem::size_of::<DmusPortParams8>());
        if copy_len >= 8 {
            ptr::copy_nonoverlapping(
                p_port_params as *const u8,
                &mut params as *mut DmusPortParams8 as *mut u8,
                copy_len,
            );
            if (params.dw_valid_params & 0x01) != 0 && params.dw_voices > 0 {
                st.voices = params.dw_voices.min(1000);
            }
            if (params.dw_valid_params & 0x02) != 0 && params.dw_channel_groups > 0 {
                st.channel_groups = params.dw_channel_groups.min(1000);
            }
            if (params.dw_valid_params & 0x04) != 0
                && (params.dw_audio_channels == 1 || params.dw_audio_channels == 2)
            {
                st.channels = params.dw_audio_channels;
            }
            if (params.dw_valid_params & 0x08) != 0 && params.dw_sample_rate >= 8_000 {
                st.sample_rate = params.dw_sample_rate.min(96_000);
            }
            if (params.dw_valid_params & 0x10) != 0 {
                st.effects = params.dw_effect_flags;
            }
            params.dw_voices = st.voices;
            params.dw_channel_groups = st.channel_groups;
            params.dw_audio_channels = st.channels;
            params.dw_sample_rate = st.sample_rate;
            params.dw_effect_flags = st.effects;
            ptr::copy_nonoverlapping(
                &params as *const DmusPortParams8 as *const u8,
                p_port_params as *mut u8,
                copy_len,
            );
        }
    }
    st.open = true;
    S_OK
}

unsafe extern "win64" fn synth_close(this: *mut ComObj<Mutex<SynthInner>>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.open {
        return DMUS_E_ALREADYCLOSED;
    }
    st.open = false;
    st.active = false;
    st.active_voices.clear();
    S_OK
}

unsafe extern "win64" fn synth_set_num_channel_groups(
    this: *mut ComObj<Mutex<SynthInner>>,
    dw_groups: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if dw_groups == 0 || dw_groups > 1000 {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.channel_groups = dw_groups;
    S_OK
}

unsafe extern "win64" fn synth_download(
    this: *mut ComObj<Mutex<SynthInner>>,
    ph_download: *mut usize,
    pv_data: *mut c_void,
    pb_free: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ph_download.is_null() || pv_data.is_null() || pb_free.is_null() {
        return E_POINTER;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.open {
        return DMUS_E_SYNTHNOTCONFIGURED;
    }
    let id = st.next_dl_id;
    st.next_dl_id = st.next_dl_id.wrapping_add(1).max(1);
    st.downloads.insert(id, pv_data as usize);
    ptr::write_unaligned(ph_download, id);
    ptr::write_unaligned(pb_free, 1); // caller may free immediately
    S_OK
}

unsafe extern "win64" fn synth_unload(
    this: *mut ComObj<Mutex<SynthInner>>,
    h_download: usize,
    _lp_free_handle: usize,
    _h_user_data: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.downloads.remove(&h_download).is_some() {
        S_OK
    } else {
        DMUS_E_INVALID_DOWNLOADID
    }
}

unsafe extern "win64" fn synth_play_buffer(
    this: *mut ComObj<Mutex<SynthInner>>,
    _rt: i64,
    pb_buffer: *mut u8,
    _cb_buffer: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pb_buffer.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.active {
        return DMUS_E_SYNTHINACTIVE;
    }
    S_OK
}

unsafe extern "win64" fn synth_get_running_stats(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_stats: *mut DmusSynthStats8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_stats.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let sz = ptr::read_unaligned(p_stats as *const u32) as usize;
    let full = std::mem::size_of::<DmusSynthStats8>();
    if sz < 32 {
        return E_INVALIDARG;
    }
    let stats = DmusSynthStats8 {
        dw_size: sz as u32,
        dw_valid_stats: 0x3F,
        dw_voices: st.active_voices.len() as u32,
        dw_total_cpu: 0,
        dw_cpu_per_voice: 0,
        dw_lost_notes: 0,
        dw_free_memory: 32 * 1024 * 1024,
        l_peak_volume: 0,
        dw_synth_mem_use: (st.downloads.len() * 4096) as u32,
    };
    ptr::copy_nonoverlapping(
        &stats as *const DmusSynthStats8 as *const u8,
        p_stats as *mut u8,
        sz.min(full),
    );
    S_OK
}

pub(crate) fn fill_synth_port_caps() -> DmusPortCaps {
    let mut caps = DmusPortCaps {
        dw_size: std::mem::size_of::<DmusPortCaps>() as u32,
        dw_flags: DMUS_PC_DLS
            | DMUS_PC_SOFTWARESYNTH
            | DMUS_PC_DIRECTSOUND
            | DMUS_PC_DLS2
            | DMUS_PC_AUDIOPATH
            | DMUS_PC_WAVE
            | DMUS_PC_GMINHARDWARE
            | DMUS_PC_SHAREABLE,
        guid_port: CLSID_DirectMusicSynth,
        dw_class: DMUS_PORT_CLASS_OUTPUT,
        dw_type: DMUS_PORT_USER_MODE_SYNTH,
        dw_memory_size: 32 * 1024 * 1024,
        dw_max_channel_groups: 1000,
        dw_max_voices: 1000,
        dw_max_audio_channels: 2,
        dw_effect_flags: 0x01,
        wsz_description: [0; 128],
    };
    write_wstr_slice(&mut caps.wsz_description, "Microsoft Synthesizer");
    caps
}

unsafe extern "win64" fn synth_get_port_caps(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_caps: *mut DmusPortCaps,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_caps.is_null() {
        return E_POINTER;
    }
    let sz = ptr::read_unaligned(p_caps as *const u32) as usize;
    let full = std::mem::size_of::<DmusPortCaps>();
    if sz < full {
        return E_INVALIDARG;
    }
    let caps = fill_synth_port_caps();
    ptr::copy_nonoverlapping(&caps as *const DmusPortCaps as *const u8, p_caps as *mut u8, full);
    S_OK
}

unsafe extern "win64" fn synth_set_master_clock(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_clock: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_clock.is_null() {
        return E_POINTER;
    }
    safe_com_addref(p_clock);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.master_clock as *mut c_void;
        st.master_clock = p_clock as usize;
        prev
    };
    safe_com_release(old);
    S_OK
}

unsafe extern "win64" fn synth_get_latency_clock(
    this: *mut ComObj<Mutex<SynthInner>>,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let clk = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.master_clock as *mut c_void
    };
    if !clk.is_null() {
        safe_com_addref(clk);
        ptr::write_unaligned(pp_clock, clk);
    } else {
        ptr::write_unaligned(pp_clock, create_reference_clock());
    }
    S_OK
}

unsafe extern "win64" fn synth_activate(
    this: *mut ComObj<Mutex<SynthInner>>,
    f_enable: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if f_enable != 0 {
        if !st.open {
            return DMUS_E_SYNTHNOTCONFIGURED;
        }
        if st.synth_sink == 0 {
            return DMUS_E_NOSYNTHSINK;
        }
        if st.active {
            return S_FALSE;
        }
        st.active = true;
    } else {
        if !st.active {
            return S_FALSE;
        }
        st.active = false;
    }
    S_OK
}

unsafe extern "win64" fn synth_set_synth_sink(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_synth_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    safe_com_addref(p_synth_sink);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.active {
            drop(st);
            safe_com_release(p_synth_sink);
            return DMUS_E_SYNTHACTIVE;
        }
        let prev = st.synth_sink as *mut c_void;
        st.synth_sink = p_synth_sink as usize;
        prev
    };
    safe_com_release(old);
    S_OK
}

unsafe extern "win64" fn synth_render(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_buffer: *mut i16,
    dw_length: u32,
    _ll_position: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_buffer.is_null() {
        return E_POINTER;
    }
    let channels = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.open {
            return DMUS_E_SYNTHNOTCONFIGURED;
        }
        st.channels.max(1) as usize
    };
    let byte_len = (dw_length as usize).saturating_mul(channels).saturating_mul(2);
    if byte_len > 0 {
        ptr::write_bytes(p_buffer as *mut u8, 0, byte_len);
    }
    S_OK
}

unsafe extern "win64" fn synth_set_channel_priority(
    this: *mut ComObj<Mutex<SynthInner>>,
    dw_channel_group: u32,
    dw_channel: u32,
    dw_priority: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.priorities.insert((dw_channel_group, dw_channel), dw_priority);
    S_OK
}

unsafe extern "win64" fn synth_get_channel_priority(
    this: *mut ComObj<Mutex<SynthInner>>,
    dw_channel_group: u32,
    dw_channel: u32,
    pdw_priority: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_priority.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let prio = st.priorities.get(&(dw_channel_group, dw_channel)).copied().unwrap_or(0x8000_0000);
    ptr::write_unaligned(pdw_priority, prio);
    S_OK
}

unsafe extern "win64" fn synth_get_format(
    this: *mut ComObj<Mutex<SynthInner>>,
    p_wfx: *mut u8,
    pdw_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_size.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.open {
        return DMUS_E_SYNTHNOTCONFIGURED;
    }
    let needed = std::mem::size_of::<WaveFormatEx>() as u32;
    if p_wfx.is_null() {
        ptr::write_unaligned(pdw_size, needed);
        return S_OK;
    }
    let avail = ptr::read_unaligned(pdw_size);
    if avail < needed {
        ptr::write_unaligned(pdw_size, needed);
        return E_INVALIDARG;
    }
    let block_align = (st.channels as u16) * 2;
    let wfx = WaveFormatEx {
        w_format_tag: 1, // WAVE_FORMAT_PCM
        n_channels: st.channels as u16,
        n_samples_per_sec: st.sample_rate,
        n_avg_bytes_per_sec: st.sample_rate * (block_align as u32),
        n_block_align: block_align,
        w_bits_per_sample: 16,
        cb_size: 0,
    };
    ptr::copy_nonoverlapping(&wfx as *const WaveFormatEx as *const u8, p_wfx, needed as usize);
    ptr::write_unaligned(pdw_size, needed);
    S_OK
}

unsafe extern "win64" fn synth_get_append(
    this: *mut ComObj<Mutex<SynthInner>>,
    pdw_append: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_append.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pdw_append, 2);
    S_OK
}

unsafe extern "win64" fn synth_play_voice(
    this: *mut ComObj<Mutex<SynthInner>>,
    _rt: i64,
    dw_voice_id: u32,
    _dw_channel_group: u32,
    _dw_channel: u32,
    _dw_dl_id: u32,
    _pr_pitch: i32,
    _vr_volume: i32,
    st_voice_start: u64,
    _st_loop_start: u64,
    _st_loop_end: u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active_voices.insert(dw_voice_id, st_voice_start as i64);
    S_OK
}

unsafe extern "win64" fn synth_stop_voice(
    this: *mut ComObj<Mutex<SynthInner>>,
    _rt: i64,
    dw_voice_id: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active_voices.remove(&dw_voice_id);
    S_OK
}

unsafe extern "win64" fn synth_get_voice_state(
    this: *mut ComObj<Mutex<SynthInner>>,
    dw_voice: *const u32,
    cb_voice: u32,
    dw_voice_state: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if dw_voice.is_null() || dw_voice_state.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    // DMUS_VOICE_STATE: BOOL bExists (4 bytes), pad (4 bytes), SAMPLE_POSITION spPosition (8 bytes) = 16 bytes
    for i in 0..(cb_voice as usize) {
        let vid = ptr::read_unaligned(dw_voice.add(i));
        let entry = dw_voice_state.add(i * 16);
        ptr::write_bytes(entry, 0, 16);
        if let Some(&pos) = st.active_voices.get(&vid) {
            ptr::write_unaligned(entry as *mut i32, 1);
            ptr::write_unaligned(entry.add(8) as *mut i64, pos);
        }
    }
    S_OK
}

unsafe extern "win64" fn synth_refresh(
    this: *mut ComObj<Mutex<SynthInner>>,
    _dw_download_id: u32,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn synth_assign_channel_to_buses(
    this: *mut ComObj<Mutex<SynthInner>>,
    _dw_channel_group: u32,
    _dw_channel: u32,
    _pdw_buses: *mut u32,
    _c_buses: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicSynthSink implementation
// ---------------------------------------------------------------------------

struct SynthSinkInner {
    synth: usize, // non-owning weak ref (matches Wine/Windows cycle avoidance)
    master_clock: usize,
    latency_clock: usize,
    dsound: usize,
    dsbuffer: usize,
    active: bool,
    sample_rate: u32,
}

impl Drop for SynthSinkInner {
    fn drop(&mut self) {
        let mc = self.master_clock as *mut c_void;
        let lc = self.latency_clock as *mut c_void;
        let ds = self.dsound as *mut c_void;
        let dsb = self.dsbuffer as *mut c_void;
        self.master_clock = 0;
        self.latency_clock = 0;
        self.dsound = 0;
        self.dsbuffer = 0;
        unsafe {
            safe_com_release(mc);
            safe_com_release(lc);
            safe_com_release(ds);
            safe_com_release(dsb);
        }
    }
}

static SYNTH_SINK_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

fn synth_sink_vtbl() -> *const usize {
    register_vtable_once(&SYNTH_SINK_VTBL, || {
        [
            sink_qi as *const () as usize,
            com_add_ref::<Mutex<SynthSinkInner>> as *const () as usize,
            com_release::<Mutex<SynthSinkInner>> as *const () as usize,
            sink_init as *const () as usize,
            sink_set_master_clock as *const () as usize,
            sink_get_latency_clock as *const () as usize,
            sink_activate as *const () as usize,
            sink_sample_to_ref_time as *const () as usize,
            sink_ref_time_to_sample as *const () as usize,
            sink_set_direct_sound as *const () as usize,
            sink_get_desired_buffer_size as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_synth_sink_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let latency = create_reference_clock();
    let inner = Mutex::new(SynthSinkInner {
        synth: 0,
        master_clock: 0,
        latency_clock: latency as *const () as usize,
        dsound: 0,
        dsbuffer: 0,
        active: false,
        sample_rate: 44_100,
    });
    let obj = ComObj::new(synth_sink_vtbl(), inner);
    let hr = sink_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

unsafe extern "win64" fn sink_qi(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicSynthSink])
}

unsafe extern "win64" fn sink_init(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    p_synth: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.synth = p_synth as usize;
    S_OK
}

unsafe extern "win64" fn sink_set_master_clock(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    p_clock: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_clock.is_null() {
        return E_POINTER;
    }
    safe_com_addref(p_clock);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.master_clock as *mut c_void;
        st.master_clock = p_clock as usize;
        prev
    };
    safe_com_release(old);
    S_OK
}

unsafe extern "win64" fn sink_get_latency_clock(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_clock.is_null() {
        return E_POINTER;
    }
    let clk = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.latency_clock as *mut c_void
    };
    safe_com_addref(clk);
    ptr::write_unaligned(pp_clock, clk);
    S_OK
}

unsafe extern "win64" fn sink_activate(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    f_enable: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active = f_enable != 0;
    S_OK
}

unsafe extern "win64" fn sink_sample_to_ref_time(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    ll_sample_time: i64,
    prf_time: *mut i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if prf_time.is_null() {
        return E_POINTER;
    }
    let sr = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.sample_rate.max(1) as i128
    };
    let rt = ((ll_sample_time as i128) * 10_000_000) / sr;
    ptr::write_unaligned(prf_time, rt as i64);
    S_OK
}

unsafe extern "win64" fn sink_ref_time_to_sample(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    rf_time: i64,
    pll_sample_time: *mut i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pll_sample_time.is_null() {
        return E_POINTER;
    }
    let sr = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.sample_rate.max(1) as i128
    };
    let sample = ((rf_time as i128) * sr) / 10_000_000;
    ptr::write_unaligned(pll_sample_time, sample as i64);
    S_OK
}

unsafe extern "win64" fn sink_set_direct_sound(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    p_dsound: *mut c_void,
    p_dsbuffer: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    safe_com_addref(p_dsound);
    safe_com_addref(p_dsbuffer);
    let (old_ds, old_dsb) = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = (st.dsound as *mut c_void, st.dsbuffer as *mut c_void);
        st.dsound = p_dsound as usize;
        st.dsbuffer = p_dsbuffer as usize;
        prev
    };
    safe_com_release(old_ds);
    safe_com_release(old_dsb);
    S_OK
}

unsafe extern "win64" fn sink_get_desired_buffer_size(
    this: *mut ComObj<Mutex<SynthSinkInner>>,
    pdw_buffer_size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdw_buffer_size.is_null() {
        return E_POINTER;
    }
    let sr = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.sample_rate
    };
    // 2 seconds of stereo 16-bit PCM
    ptr::write_unaligned(pdw_buffer_size, sr * 4 * 2);
    S_OK
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

unsafe fn create_instance(clsid: Guid, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if clsid == CLSID_DirectMusicSynth {
        create_synth_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicSynthSink {
        create_synth_sink_qi(riid, ppv)
    } else {
        crate::misc::dmusic::common::CLASS_E_CLASSNOTAVAILABLE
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
        &[CLSID_DirectMusicSynth, CLSID_DirectMusicSynthSink],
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
    fn synth_and_sink_lifecycle() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicSynth, &IID_IClassFactory, &mut cf), S_OK);
            let mut synth: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicSynth8 as *const Guid as u64, &mut synth as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let mut params = DmusPortParams8 {
                dw_size: std::mem::size_of::<DmusPortParams8>() as u32,
                dw_valid_params: 0x0F,
                dw_voices: 32,
                dw_channel_groups: 2,
                dw_audio_channels: 2,
                dw_sample_rate: 44_100,
                ..Default::default()
            };
            assert_eq!(call_slot(synth, 3, &mut params as *mut DmusPortParams8 as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);

            // Create sink and attach
            let mut sink: *mut c_void = ptr::null_mut();
            assert_eq!(create_synth_sink_qi(&IID_IDirectMusicSynthSink, &mut sink), S_OK);
            assert_eq!(call_slot(synth, 14, sink as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(call_slot(synth, 13, 1, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);

            // Render silence
            let mut pcm = [123i16; 128];
            assert_eq!(call_slot(synth, 15, pcm.as_mut_ptr() as u64, 64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert!(pcm.iter().all(|&s| s == 0));

            // Sink sample <-> reftime conversion
            let mut rt = 0i64;
            assert_eq!(call_slot(sink, 7, 44_100, &mut rt as *mut i64 as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(rt, 10_000_000);

            assert_eq!(call_slot(synth, 4, 0, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            com_call_release(sink);
            com_call_release(synth);
        }
    }
}
