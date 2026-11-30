// Ported from Wine 11.23 dlls/infosoft/ and include/indexsrv.idl, include/cierror.h (LGPL-2.1-or-later)
//! `infosoft.dll`: Language-Neutral Word Breaker COM server (`CLSID_wb_Neutral`
//! exposing `IWordBreaker`, 7 vtable slots) with streaming `TEXT_SOURCE` buffer
//! refill and `IWordSink::PutWord` tokenization.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_slot_raw, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::types::{BOOL, E_INVALIDARG, E_POINTER, FALSE, HRESULT, S_FALSE, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/infosoft/infosoft.idl & include/indexsrv.idl
pub const CLSID_wb_Neutral: Guid = guid("369647e0-17b0-11ce-9950-00aa004bbb1f");
pub const IID_IWordBreaker: Guid = guid("d53552c8-77e3-101a-b552-08002b33b0e6");
pub const IID_IWordSink: Guid = guid("cc907054-c058-101a-b554-08002b33b0e6");
pub const IID_IPhraseSink: Guid = guid("cc906ff0-c058-101a-b554-08002b33b0e6");

// Word breaker HRESULT constants (include/cierror.h)
pub const WBREAK_E_END_OF_TEXT: HRESULT = 0x8004_1780u32 as i32;
pub const LANGUAGE_S_LARGE_WORD: HRESULT = 0x0004_1781u32 as i32;
pub const WBREAK_E_QUERY_ONLY: HRESULT = 0x8004_1782u32 as i32;
pub const WBREAK_E_BUFFER_TOO_SMALL: HRESULT = 0x8004_1783u32 as i32;
pub const LANGUAGE_E_DATABASE_NOT_FOUND: HRESULT = 0x8004_1784u32 as i32;
pub const WBREAK_E_INIT_FAILED: HRESULT = 0x8004_1785u32 as i32;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TEXT_SOURCE {
    pub pfnFillTextBuffer: usize,
    pub awcBuffer: *const u16,
    pub iEnd: u32,
    pub iCur: u32,
}

const _: () = assert!(std::mem::size_of::<TEXT_SOURCE>() == 24);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

fn is_unicode_punctuation(c: char) -> bool {
    let cp = c as u32;
    c.is_ascii_punctuation()
        || matches!(
            cp,
            0x00A1..=0x00BF
                | 0x2010..=0x2027
                | 0x2030..=0x205E
                | 0x3001..=0x3003
                | 0x3008..=0x301F
                | 0xFF01..=0xFF0F
                | 0xFF1A..=0xFF20
                | 0xFF3B..=0xFF40
                | 0xFF5B..=0xFF65
        )
}

#[inline]
fn is_word_delimiter(ch: u16) -> bool {
    if ch == 0 {
        return true;
    }
    match char::from_u32(ch as u32) {
        Some(c) => c.is_whitespace() || is_unicode_punctuation(c),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// IWordBreaker (7 slots: IUnknown + Init, BreakText, ComposePhrase, GetLicenseToUse)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct WordBreakerState {
    query_mode: bool,
    max_token_size: u32,
}

struct WordBreakerInner {
    state: Mutex<WordBreakerState>,
}

impl Drop for WordBreakerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PWordBreaker = *mut ComObj<WordBreakerInner>;

unsafe extern "win64" fn wb_qi(
    this: PWordBreaker,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWordBreaker])
}

unsafe extern "win64" fn wb_init(
    this: PWordBreaker,
    f_query: BOOL,
    ul_max_token_size: u32,
    pf_license: *mut BOOL,
) -> HRESULT {
    if this.is_null() || pf_license.is_null() {
        return E_INVALIDARG;
    }
    {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.query_mode = f_query != 0;
        st.max_token_size = ul_max_token_size;
    }
    std::ptr::write_unaligned(pf_license, FALSE);
    S_OK
}

unsafe fn emit_word(
    p_word_sink: *mut c_void,
    p_text_source: *mut TEXT_SOURCE,
    ts: &mut TEXT_SOURCE,
    len: u32,
) -> HRESULT {
    if len == 0 {
        return S_OK;
    }
    let start = ts.iCur;
    // Sync TEXT_SOURCE before invoking callback so guest observers see consistent state.
    std::ptr::write_unaligned(p_text_source, *ts);
    let hr = if p_word_sink.is_null() {
        S_OK
    } else {
        let word_ptr = ts.awcBuffer.add(start as usize);
        com_call_slot_raw(
            p_word_sink,
            3, // IWordSink::PutWord(cwc, pwcInBuf, cwcSrcLen, cwcSrcPos)
            &[len as u64, word_ptr as u64, len as u64, start as u64],
        )
        .map(|v| v as HRESULT)
        .unwrap_or(E_POINTER)
    };
    ts.iCur = start.saturating_add(len);
    std::ptr::write_unaligned(p_text_source, *ts);
    hr
}

unsafe extern "win64" fn wb_break_text(
    this: PWordBreaker,
    p_text_source: *mut TEXT_SOURCE,
    p_word_sink: *mut c_void,
    _p_phrase_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_text_source.is_null() {
        return E_INVALIDARG;
    }
    // Snapshot max_token_size and release Mutex BEFORE invoking any guest callbacks.
    let max_token_size = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .max_token_size;

    let mut state: u8 = 0; // 0 = skip delimiters, 1 = accumulate word
    let mut empty_refills: u32 = 0;

    loop {
        let mut ts = std::ptr::read_unaligned(p_text_source);
        if ts.iCur > ts.iEnd {
            return E_INVALIDARG;
        }
        if ts.iCur < ts.iEnd && ts.awcBuffer.is_null() {
            return E_INVALIDARG;
        }

        let mut len: u32 = 0;
        while ts.iCur.saturating_add(len) < ts.iEnd {
            let idx = (ts.iCur + len) as usize;
            let ch = std::ptr::read_unaligned(ts.awcBuffer.add(idx));
            if state == 0 {
                if is_word_delimiter(ch) {
                    ts.iCur += 1;
                } else {
                    state = 1;
                }
            } else if !is_word_delimiter(ch) {
                len += 1;
                if max_token_size > 0 && len >= max_token_size {
                    let hr = emit_word(p_word_sink, p_text_source, &mut ts, len);
                    if hr < 0 {
                        return hr;
                    }
                    len = 0;
                }
            } else {
                let hr = emit_word(p_word_sink, p_text_source, &mut ts, len);
                if hr < 0 {
                    return hr;
                }
                len = 0;
                state = 0;
            }
        }

        if len > 0 {
            let hr = emit_word(p_word_sink, p_text_source, &mut ts, len);
            if hr < 0 {
                return hr;
            }
            state = 0;
        } else {
            std::ptr::write_unaligned(p_text_source, ts);
        }

        let fill_fn = ts.pfnFillTextBuffer;
        if fill_fn == 0 {
            break;
        }
        let fill_hr =
            crate::call_guest8(fill_fn, p_text_source as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
        if fill_hr != S_OK {
            break;
        }

        let next_ts = std::ptr::read_unaligned(p_text_source);
        if next_ts.iCur >= next_ts.iEnd {
            empty_refills += 1;
            if empty_refills > 16 {
                break;
            }
        } else {
            empty_refills = 0;
        }
    }

    S_OK
}

unsafe extern "win64" fn wb_compose_phrase(
    _this: PWordBreaker,
    pwc_noun: *const u16,
    cwc_noun: u32,
    pwc_modifier: *const u16,
    cwc_modifier: u32,
    _ul_attachment_type: u32,
    pwc_phrase: *mut u16,
    pcwc_phrase: *mut u32,
) -> HRESULT {
    if pcwc_phrase.is_null() {
        return E_INVALIDARG;
    }
    if (cwc_noun > 0 && pwc_noun.is_null()) || (cwc_modifier > 0 && pwc_modifier.is_null()) {
        return E_INVALIDARG;
    }
    let sep = u32::from(cwc_noun > 0 && cwc_modifier > 0);
    let Some(needed) = cwc_modifier
        .checked_add(sep)
        .and_then(|v| v.checked_add(cwc_noun))
    else {
        return E_INVALIDARG;
    };
    let cap = std::ptr::read_unaligned(pcwc_phrase);
    if pwc_phrase.is_null() || cap < needed {
        std::ptr::write_unaligned(pcwc_phrase, needed);
        return WBREAK_E_BUFFER_TOO_SMALL;
    }
    let mut pos = 0usize;
    for i in 0..cwc_modifier as usize {
        let u = std::ptr::read_unaligned(pwc_modifier.add(i));
        std::ptr::write_unaligned(pwc_phrase.add(pos), u);
        pos += 1;
    }
    if sep != 0 {
        std::ptr::write_unaligned(pwc_phrase.add(pos), b' ' as u16);
        pos += 1;
    }
    for i in 0..cwc_noun as usize {
        let u = std::ptr::read_unaligned(pwc_noun.add(i));
        std::ptr::write_unaligned(pwc_phrase.add(pos), u);
        pos += 1;
    }
    std::ptr::write_unaligned(pcwc_phrase, needed);
    S_OK
}

unsafe extern "win64" fn wb_get_license_to_use(
    _this: PWordBreaker,
    ppwcs_license: *mut *const u16,
) -> HRESULT {
    if ppwcs_license.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppwcs_license, std::ptr::null());
    S_OK
}

fn word_breaker_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wb_qi as *const () as usize,
            com_add_ref::<WordBreakerInner> as *const () as usize,
            com_release::<WordBreakerInner> as *const () as usize,
            wb_init as *const () as usize,
            wb_break_text as *const () as usize,
            wb_compose_phrase as *const () as usize,
            wb_get_license_to_use as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

struct InfoSoftClassFactory;

impl Drop for InfoSoftClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<InfoSoftClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PClassFac,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let wb = ComObj::new(
        word_breaker_vtbl(),
        WordBreakerInner {
            state: Mutex::new(WordBreakerState::default()),
        },
    );
    let hr = wb_qi(wb, riid, ppv);
    ComObj::release(wb);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PClassFac, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<InfoSoftClassFactory> as *const () as usize,
            com_release::<InfoSoftClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 infosoft.spec)
// ---------------------------------------------------------------------------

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
        return E_INVALIDARG;
    };
    if clsid != CLSID_wb_Neutral {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), InfoSoftClassFactory);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::strings::{read_wide_slice, to_wide, to_wide_z};
    use crate::types::TRUE;

    struct CaptureSink {
        words: Mutex<Vec<(u32, String)>>,
    }

    type PCaptureSink = *mut ComObj<CaptureSink>;

    unsafe extern "win64" fn sink_qi(
        this: PCaptureSink,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IWordSink])
    }

    unsafe extern "win64" fn sink_put_word(
        this: PCaptureSink,
        cwc: u32,
        pwc_in_buf: *const u16,
        cwc_src_len: u32,
        cwc_src_pos: u32,
    ) -> HRESULT {
        assert_eq!(cwc, cwc_src_len);
        let units = read_wide_slice(pwc_in_buf, cwc as usize);
        let word = String::from_utf16_lossy(&units);
        ComObj::inner(this)
            .words
            .lock()
            .unwrap()
            .push((cwc_src_pos, word));
        S_OK
    }

    unsafe extern "win64" fn sink_nop(_this: PCaptureSink) -> HRESULT {
        S_OK
    }

    fn capture_sink_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                sink_qi as *const () as usize,
                com_add_ref::<CaptureSink> as *const () as usize,
                com_release::<CaptureSink> as *const () as usize,
                sink_put_word as *const () as usize,
                sink_nop as *const () as usize,
                sink_nop as *const () as usize,
                sink_nop as *const () as usize,
                sink_nop as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn fillbuf_none(_ts: *mut TEXT_SOURCE) -> HRESULT {
        WBREAK_E_END_OF_TEXT
    }

    unsafe extern "win64" fn fillbuf_many(p_ts: *mut TEXT_SOURCE) -> HRESULT {
        let mut ts = std::ptr::read_unaligned(p_ts);
        let next_ptr = ts.awcBuffer.add(ts.iEnd as usize);
        if std::ptr::read_unaligned(next_ptr) == 0 {
            return WBREAK_E_END_OF_TEXT;
        }
        let mut i = 0usize;
        while {
            let u = std::ptr::read_unaligned(next_ptr.add(i));
            u != 0 && u != b' ' as u16
        } {
            i += 1;
        }
        if std::ptr::read_unaligned(next_ptr.add(i)) == b' ' as u16 {
            i += 1;
        }
        ts.awcBuffer = next_ptr;
        ts.iCur = 0;
        ts.iEnd = i as u32;
        std::ptr::write_unaligned(p_ts, ts);
        S_OK
    }

    #[test]
    fn exports_present_in_infosoft_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "infosoft.dll")
            .expect("infosoft.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn neutral_word_breaker_single_and_streaming_chunks() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            crate::register_native_va(fillbuf_none as *const () as usize as u64, fillbuf_none as *const () as usize);
            crate::register_native_va(fillbuf_many as *const () as usize as u64, fillbuf_many as *const () as usize);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_wb_Neutral, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut wb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IWordBreaker as *const Guid as u64,
                        &mut wb as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!wb.is_null());

            // Init
            let mut license: BOOL = TRUE;
            assert_eq!(
                com_call_slot_raw(wb, 3, &[FALSE as u64, 0x100, &mut license as *mut BOOL as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(license, FALSE);

            // Wine infosoft test #1: single contiguous buffer with punctuation.
            let sample = to_wide_z("square, circle! triangle   box");
            let sink = ComObj::new(
                capture_sink_vtbl(),
                CaptureSink {
                    words: Mutex::new(Vec::new()),
                },
            );
            let mut ts = TEXT_SOURCE {
                pfnFillTextBuffer: fillbuf_none as *const () as usize,
                awcBuffer: sample.as_ptr(),
                iEnd: (sample.len() - 1) as u32,
                iCur: 0,
            };
            assert_eq!(
                com_call_slot_raw(
                    wb,
                    4,
                    &[&mut ts as *mut TEXT_SOURCE as u64, sink as u64, 0]
                ),
                Some(S_OK as u32 as u64)
            );
            let words = ComObj::inner(sink).words.lock().unwrap().clone();
            assert_eq!(
                words,
                vec![
                    (0, "square".to_string()),
                    (8, "circle".to_string()),
                    (16, "triangle".to_string()),
                    (27, "box".to_string()),
                ]
            );

            // Wine infosoft test #2: streaming chunks via fillbuf_many (unaligned TEXT_SOURCE).
            ComObj::inner(sink).words.lock().unwrap().clear();
            let stream_sample = to_wide_z("square circle triangle box");
            let mut ts_buf = [0u8; std::mem::size_of::<TEXT_SOURCE>() + 4];
            let ts_unaligned = ts_buf.as_mut_ptr().add(1) as *mut TEXT_SOURCE;
            std::ptr::write_unaligned(
                ts_unaligned,
                TEXT_SOURCE {
                    pfnFillTextBuffer: fillbuf_many as *const () as usize,
                    awcBuffer: stream_sample.as_ptr(),
                    iEnd: 0,
                    iCur: 0,
                },
            );
            assert_eq!(fillbuf_many(ts_unaligned), S_OK);
            assert_eq!(
                com_call_slot_raw(wb, 4, &[ts_unaligned as u64, sink as u64, 0]),
                Some(S_OK as u32 as u64)
            );
            let stream_words: Vec<String> = ComObj::inner(sink)
                .words
                .lock()
                .unwrap()
                .iter()
                .map(|(_, w)| w.clone())
                .collect();
            assert_eq!(stream_words, vec!["square", "circle", "triangle", "box"]);

            // ComposePhrase (slot 5): buffer too small then exact fit.
            let noun = to_wide("box");
            let modifier = to_wide("blue");
            let mut phrase = [0u16; 16];
            let mut plen: u32 = 2;
            assert_eq!(
                com_call_slot_raw(
                    wb,
                    5,
                    &[
                        noun.as_ptr() as u64,
                        noun.len() as u64,
                        modifier.as_ptr() as u64,
                        modifier.len() as u64,
                        0,
                        phrase.as_mut_ptr() as u64,
                        &mut plen as *mut u32 as u64,
                    ]
                ),
                Some(WBREAK_E_BUFFER_TOO_SMALL as u32 as u64)
            );
            assert_eq!(plen, 8);
            assert_eq!(
                com_call_slot_raw(
                    wb,
                    5,
                    &[
                        noun.as_ptr() as u64,
                        noun.len() as u64,
                        modifier.as_ptr() as u64,
                        modifier.len() as u64,
                        0,
                        phrase.as_mut_ptr() as u64,
                        &mut plen as *mut u32 as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(String::from_utf16_lossy(&phrase[..plen as usize]), "blue box");

            // GetLicenseToUse (slot 6).
            let mut lic_ptr = 0x1usize as *const u16;
            assert_eq!(
                com_call_slot_raw(wb, 6, &[&mut lic_ptr as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert!(lic_ptr.is_null());

            ComObj::release(sink);
            com_call_release(wb);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
