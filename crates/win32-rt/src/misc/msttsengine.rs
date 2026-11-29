// Ported from Wine 11.23 dlls/msttsengine/ and include/sapiddk.idl (LGPL-2.1-or-later)

//! `msttsengine.dll`: Microsoft SAPI 5.4 Text-To-Speech Engine COM server
//! (`CLSID_TTSEngineCom`).
//!
//! Exports `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Instantiates `CLSID_TTSEngineCom`
//! (`{c64501f6-e6e6-451f-a150-25d0839bc510}`) exposing:
//! - `ISpTTSEngine` (`Speak`, `GetOutputFormat`)
//! - `ISpObjectWithToken` (`SetObjectToken`, `GetObjectToken`)

use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, qi_helper,
    read_guid, register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IUnknown,
};
use crate::misc::mp3dmod::WaveFormatEx;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::sapi::SPDFID_WAVEFORMATEX;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, LPCWSTR, S_FALSE,
    S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs, IIDs, SAPI Constants & Win64 ABI Structures (sapiddk.idl / sapi.idl)
// ============================================================================

pub const CLSID_TTSEngineCom: Guid = guid("c64501f6-e6e6-451f-a150-25d0839bc510");
pub const IID_ISpTTSEngine: Guid = guid("a74d7c8e-4cc5-4f2f-a6eb-804dee18500e");
pub const IID_ISpObjectWithToken: Guid = guid("5b559f40-e952-11d2-bb91-00c04f8ee6c0");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const SPERR_ALREADY_INITIALIZED: HRESULT = 0x8004_5002u32 as HRESULT;

const WAVE_FORMAT_PCM: u16 = 0x0001;
const SPVA_SPEAK: u32 = 0;
const SPVA_SILENCE: u32 = 1;
const SPVES_ABORT: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SpvPitch {
    pub middle_adj: i32,
    pub range_adj: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpvContext {
    pub p_category: LPCWSTR,
    pub p_before: LPCWSTR,
    pub p_after: LPCWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpvState {
    pub e_action: u32,
    pub lang_id: u16,
    pub w_reserved: u16,
    pub emph_adj: i32,
    pub rate_adj: i32,
    pub volume: u32,
    pub pitch_adj: SpvPitch,
    pub silence_msecs: u32,
    pub p_phone_ids: *const u16,
    pub e_part_of_speech: u32,
    pub context: SpvContext,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpvTextFrag {
    pub p_next: *const SpvTextFrag,
    pub state: SpvState,
    pub p_text_start: LPCWSTR,
    pub ul_text_len: u32,
    pub ul_text_src_offset: u32,
}

const _: () = assert!(std::mem::size_of::<SpvState>() == 72);
const _: () = assert!(std::mem::size_of::<SpvTextFrag>() == 96);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Lock-Safe COM Pointer Holder
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn retain(p: *mut c_void) -> Option<Arc<Self>> {
        if p.is_null() {
            None
        } else {
            com_call_add_ref(p);
            Some(Arc::new(Self(p as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// TTSEngineCom Multi-Interface COM Object (`ISpTTSEngine` + `ISpObjectWithToken`)
// ============================================================================

struct TtsEngineState {
    token: Option<Arc<OwnedCom>>,
}

#[repr(C)]
struct TtsEngineObj {
    vtbl_engine: *const usize,
    vtbl_token: *const usize,
    refs: AtomicU32,
    state: Mutex<TtsEngineState>,
}

fn engine_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            eng_qi as *const () as usize,
            eng_add_ref as *const () as usize,
            eng_release as *const () as usize,
            eng_speak as *const () as usize,
            eng_get_output_format as *const () as usize,
        ]
    })
}

fn token_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            tok_qi as *const () as usize,
            tok_add_ref as *const () as usize,
            tok_release as *const () as usize,
            tok_set_object_token as *const () as usize,
            tok_get_object_token as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn obj_from_engine(this: usize) -> *mut TtsEngineObj {
    this as *mut TtsEngineObj
}

#[inline]
unsafe fn obj_from_token(this: usize) -> *mut TtsEngineObj {
    let off = offset_of!(TtsEngineObj, vtbl_token);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut TtsEngineObj
    }
}

unsafe fn tts_qi(obj: *mut TtsEngineObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as usize;
    let target = if iid == IID_IUnknown || iid == IID_ISpTTSEngine {
        base
    } else if iid == IID_ISpObjectWithToken {
        base + offset_of!(TtsEngineObj, vtbl_token)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn tts_add_ref(obj: *mut TtsEngineObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn tts_release(obj: *mut TtsEngineObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let tok = (*obj)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .token
            .take();
        drop(tok);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn eng_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    tts_qi(obj_from_engine(this), riid, ppv)
}
unsafe extern "win64" fn eng_add_ref(this: usize) -> u32 {
    tts_add_ref(obj_from_engine(this))
}
unsafe extern "win64" fn eng_release(this: usize) -> u32 {
    tts_release(obj_from_engine(this))
}

unsafe extern "win64" fn tok_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    tts_qi(obj_from_token(this), riid, ppv)
}
unsafe extern "win64" fn tok_add_ref(this: usize) -> u32 {
    tts_add_ref(obj_from_token(this))
}
unsafe extern "win64" fn tok_release(this: usize) -> u32 {
    tts_release(obj_from_token(this))
}

/// `ISpTTSEngine::Speak`: walks `SPVTEXTFRAG` fragments, checks
/// `ISpTTSEngineSite::GetActions()` (slot 5) for abort, and writes PCM frames
/// to `ISpTTSEngineSite::Write()` (slot 6).
unsafe extern "win64" fn eng_speak(
    this: usize,
    _dw_speak_flags: DWORD,
    rguid_format_id: *const Guid,
    p_wfx: *const WaveFormatEx,
    p_frag_list: *const SpvTextFrag,
    p_output_site: *mut c_void,
) -> HRESULT {
    if obj_from_engine(this).is_null() {
        return E_INVALIDARG;
    }
    if p_output_site.is_null() {
        return E_INVALIDARG;
    }
    if !rguid_format_id.is_null() {
        let fmt_id = ptr::read_unaligned(rguid_format_id);
        if fmt_id != Guid::ZERO && fmt_id != SPDFID_WAVEFORMATEX {
            return E_INVALIDARG;
        }
    }

    let (sample_rate, channels, bits) = if !p_wfx.is_null() {
        let wfx = ptr::read_unaligned(p_wfx);
        (
            wfx.n_samples_per_sec.clamp(8000, 96000),
            wfx.n_channels.clamp(1, 2),
            if wfx.w_bits_per_sample == 8 { 8u16 } else { 16u16 },
        )
    } else {
        (22050u32, 1u16, 16u16)
    };
    let bytes_per_frame = (channels as usize) * (bits as usize / 8);

    let mut cur = p_frag_list;
    let mut visited = 0usize;
    while !cur.is_null() && visited < 1024 {
        visited += 1;
        // Check ISpTTSEngineSite::GetActions (slot 5) for abort.
        let actions = com_call_slot(p_output_site, 5, 0, 0, 0) as u32;
        if (actions & SPVES_ABORT) != 0 {
            return S_OK;
        }

        let frag = ptr::read_unaligned(cur);
        let num_frames: usize = match frag.state.e_action {
            SPVA_SILENCE => {
                let ms = frag.state.silence_msecs.min(5000) as usize;
                (sample_rate as usize * ms) / 1000
            }
            SPVA_SPEAK => {
                // ~40ms per character capped at 2s per fragment
                let chars = (frag.ul_text_len as usize).min(50);
                if chars == 0 {
                    0
                } else {
                    ((sample_rate as usize) * chars * 40) / 1000
                }
            }
            _ => 0,
        };

        if num_frames > 0 {
            let total_bytes = num_frames.saturating_mul(bytes_per_frame);
            let fill_byte = if bits == 8 { 128u8 } else { 0u8 };
            let buf = vec![fill_byte; total_bytes];
            let mut written = 0u32;
            let hr = com_call_slot(
                p_output_site,
                6,
                buf.as_ptr() as u64,
                buf.len() as u64,
                (&mut written as *mut u32) as u64,
            );
            if hr < 0 {
                return hr;
            }
        }
        cur = frag.p_next;
    }

    S_OK
}

/// `ISpTTSEngine::GetOutputFormat`: reports supported PCM output format
/// (`SPDFID_WaveFormatEx` + `CoTaskMemAlloc`'d `WAVEFORMATEX`).
unsafe extern "win64" fn eng_get_output_format(
    this: usize,
    _p_target_fmt_id: *const Guid,
    p_target_wfx: *const WaveFormatEx,
    p_output_fmt_id: *mut Guid,
    pp_co_mem_output_wfx: *mut *mut WaveFormatEx,
) -> HRESULT {
    if obj_from_engine(this).is_null() {
        return E_INVALIDARG;
    }
    if p_output_fmt_id.is_null() || pp_co_mem_output_wfx.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_co_mem_output_wfx as *mut *mut c_void);

    let (sample_rate, channels, bits) = if !p_target_wfx.is_null() {
        let tw = ptr::read_unaligned(p_target_wfx);
        let ch = tw.n_channels;
        let rate = tw.n_samples_per_sec;
        if tw.w_format_tag == WAVE_FORMAT_PCM
            && (1..=2).contains(&ch)
            && matches!(tw.w_bits_per_sample, 8 | 16)
            && (8000..=48000).contains(&rate)
        {
            (rate, ch, tw.w_bits_per_sample)
        } else {
            (22050, 1, 16)
        }
    } else {
        (22050, 1, 16)
    };

    let block_align = channels * (bits / 8);
    let wfx = WaveFormatEx {
        w_format_tag: WAVE_FORMAT_PCM,
        n_channels: channels,
        n_samples_per_sec: sample_rate,
        n_avg_bytes_per_sec: sample_rate.saturating_mul(block_align as u32),
        n_block_align: block_align,
        w_bits_per_sample: bits,
        cb_size: 0,
    };

    let mem = CoTaskMemAlloc(std::mem::size_of::<WaveFormatEx>()) as *mut WaveFormatEx;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(mem, wfx);
    write_guid(p_output_fmt_id, SPDFID_WAVEFORMATEX);
    ptr::write_unaligned(pp_co_mem_output_wfx, mem);
    S_OK
}

unsafe extern "win64" fn tok_set_object_token(this: usize, token: *mut c_void) -> HRESULT {
    let obj = obj_from_token(this);
    if obj.is_null() || token.is_null() {
        return E_INVALIDARG;
    }
    let already_set = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .token
        .is_some();
    if already_set {
        return SPERR_ALREADY_INITIALIZED;
    }
    let retained = OwnedCom::retain(token);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.token.is_some() {
        drop(st);
        drop(retained);
        return SPERR_ALREADY_INITIALIZED;
    }
    st.token = retained;
    S_OK
}

unsafe extern "win64" fn tok_get_object_token(
    this: usize,
    pp_token: *mut *mut c_void,
) -> HRESULT {
    if pp_token.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_token);
    let obj = obj_from_token(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let held = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .token
        .clone();
    if let Some(tok) = held {
        let p = tok.as_ptr();
        com_call_add_ref(p);
        ptr::write_unaligned(pp_token, p);
        S_OK
    } else {
        S_FALSE
    }
}

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct ClassFactoryInner;
type PCF = *mut ComObj<ClassFactoryInner>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: PCF) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: PCF,
    outer: *mut c_void,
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
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(TtsEngineObj {
        vtbl_engine: engine_vtbl(),
        vtbl_token: token_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(TtsEngineState { token: None }),
    }));
    let hr = com_call_qi(obj as *mut c_void, &iid, ppv);
    tts_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(this: PCF, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_TTSEngineCom {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), ClassFactoryInner);
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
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
    use crate::com::com_call_slot_raw;
    use crate::misc::ole32::CoTaskMemFree;
    use crate::misc::sapi::{CLSID_SpObjectToken, IID_ISpObjectToken};

    struct MockSiteInner {
        written_bytes: Mutex<usize>,
    }

    unsafe extern "win64" fn site_qi(
        this: *mut ComObj<MockSiteInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[])
    }
    unsafe extern "win64" fn site_noop(_this: *mut ComObj<MockSiteInner>) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn site_get_actions(_this: *mut ComObj<MockSiteInner>) -> DWORD {
        0 // SPVES_CONTINUE
    }
    unsafe extern "win64" fn site_write(
        this: *mut ComObj<MockSiteInner>,
        _buf: *const c_void,
        cb: u32,
        pcb_written: *mut u32,
    ) -> HRESULT {
        *ComObj::inner(this).written_bytes.lock().unwrap() += cb as usize;
        if !pcb_written.is_null() {
            ptr::write_unaligned(pcb_written, cb);
        }
        S_OK
    }

    fn mock_site_vtbl() -> *const usize {
        static V: OnceLock<[usize; 11]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                site_qi as *const () as usize,
                com_add_ref::<MockSiteInner> as *const () as usize,
                crate::com::com_release::<MockSiteInner> as *const () as usize,
                site_noop as *const () as usize, // AddEvents
                site_noop as *const () as usize, // GetEventInterest
                site_get_actions as *const () as usize,
                site_write as *const () as usize,
                site_noop as *const () as usize, // GetRate
                site_noop as *const () as usize, // GetVolume
                site_noop as *const () as usize, // GetSkipInfo
                site_noop as *const () as usize, // CompleteSkip
            ]
        })
    }

    #[test]
    fn tts_engine_token_format_and_speak() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_TTSEngineCom, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut eng: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_ISpTTSEngine as *const Guid) as u64,
                    (&mut eng as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // GetOutputFormat -> SPDFID_WAVEFORMATEX + 22050 Hz 16-bit mono PCM
            let mut out_fmt = Guid::ZERO;
            let mut out_wfx: *mut WaveFormatEx = ptr::null_mut();
            let hr = com_call_slot_raw(
                eng,
                4,
                &[
                    0,
                    0,
                    (&mut out_fmt as *mut Guid) as u64,
                    (&mut out_wfx as *mut *mut WaveFormatEx) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(out_fmt, SPDFID_WAVEFORMATEX);
            assert!(!out_wfx.is_null());
            let wfx = ptr::read_unaligned(out_wfx);
            assert_eq!({ wfx.w_format_tag }, WAVE_FORMAT_PCM);
            assert_eq!({ wfx.n_samples_per_sec }, 22050);

            // ISpObjectWithToken lifecycle
            let mut owt: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(eng, &IID_ISpObjectWithToken, &mut owt), S_OK);
            let mut got_tok: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(owt, 4, (&mut got_tok as *mut *mut c_void) as u64, 0, 0),
                S_FALSE
            );
            assert!(got_tok.is_null());

            // Obtain a real SpObjectToken from sapi.dll
            let mut sapi_cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                crate::misc::sapi::DllGetClassObject(
                    &CLSID_SpObjectToken,
                    &IID_IClassFactory,
                    &mut sapi_cf
                ),
                S_OK
            );
            let mut tok: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    sapi_cf,
                    3,
                    0,
                    (&IID_ISpObjectToken as *const Guid) as u64,
                    (&mut tok as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(owt, 3, tok as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(owt, 3, tok as u64, 0, 0),
                SPERR_ALREADY_INITIALIZED
            );
            assert_eq!(
                com_call_slot(owt, 4, (&mut got_tok as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_tok, tok);
            com_call_release(got_tok);
            com_call_release(tok);
            com_call_release(sapi_cf);

            // Speak writes PCM bytes to ISpTTSEngineSite
            let site = ComObj::new(mock_site_vtbl(), MockSiteInner { written_bytes: Mutex::new(0) });
            let text: [u16; 5] = [b'H' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16];
            let frag = SpvTextFrag {
                p_next: ptr::null(),
                state: SpvState {
                    e_action: SPVA_SPEAK,
                    lang_id: 0x0409,
                    w_reserved: 0,
                    emph_adj: 0,
                    rate_adj: 0,
                    volume: 100,
                    pitch_adj: SpvPitch::default(),
                    silence_msecs: 0,
                    p_phone_ids: ptr::null(),
                    e_part_of_speech: 0,
                    context: SpvContext {
                        p_category: ptr::null(),
                        p_before: ptr::null(),
                        p_after: ptr::null(),
                    },
                },
                p_text_start: text.as_ptr(),
                ul_text_len: 5,
                ul_text_src_offset: 0,
            };
            let hr = com_call_slot_raw(
                eng,
                3,
                &[
                    0,
                    (&SPDFID_WAVEFORMATEX as *const Guid) as u64,
                    out_wfx as u64,
                    (&frag as *const SpvTextFrag) as u64,
                    site as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(*ComObj::inner(site).written_bytes.lock().unwrap() > 0);

            com_call_release(site as *mut c_void);
            CoTaskMemFree(out_wfx as *mut c_void);
            com_call_release(owt);
            com_call_release(eng);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
