// Ported from Wine 11.23 dlls/quartz/ (LGPL-2.1-or-later)
//! `quartz.dll`: DirectShow core runtime.
//!
//! Exports `AMGetErrorTextA`, `AMGetErrorTextW`, `AmpFactorToDB`, `DBToAmpFactor`,
//! `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and `DllUnregisterServer`.
//! Provides COM factories and implementations for `CLSID_FilterGraph`,
//! `CLSID_FilterGraphNoThread`, `CLSID_SystemClock`, `CLSID_AsyncReader`,
//! `CLSID_MemoryAllocator`, `CLSID_FilterMapper`, `CLSID_FilterMapper2`,
//! `CLSID_SeekingPassThru`, and standard DirectShow video/audio filters.

pub(crate) mod abi;
pub(crate) mod allocator;
mod avidec;
pub(crate) mod clock;
pub(crate) mod filters;
pub(crate) mod graph;
mod proxy;

pub use proxy::GetProxyDllInfo;
// @exports GetProxyDllInfo

use abi::*;
use allocator::create_memory_allocator;
use clock::create_system_clock;
use filters::{
    create_async_reader, create_filter_mapper, create_seeking_passthru, create_standard_filter,
};
use graph::create_filter_graph;

use crate::com::{
    com_add_ref, com_release, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj,
    Guid, IID_IClassFactory,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// DirectShow Class Registry & IClassFactory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuartzClass {
    SystemClock,
    FilterGraph,
    FilterGraphNoThread,
    AsyncReader,
    MemoryAllocator,
    FilterMapper,
    FilterMapper2,
    SeekingPassThru,
    VideoRenderer,
    VideoRendererDefault,
    VideoMixingRenderer,
    VideoMixingRenderer9,
    AllocPresenter,
    DSoundRender,
    AudioRender,
    AviSplitter,
    AviDec,
    Mpeg1Splitter,
    WaveParser,
    AcmWrapper,
    Colour,
    MpegAudioCodec,
    MpegVideoCodec,
}

fn classify_clsid(clsid: &Guid) -> Option<QuartzClass> {
    if *clsid == CLSID_SystemClock {
        Some(QuartzClass::SystemClock)
    } else if *clsid == CLSID_FilterGraph {
        Some(QuartzClass::FilterGraph)
    } else if *clsid == CLSID_FilterGraphNoThread {
        Some(QuartzClass::FilterGraphNoThread)
    } else if *clsid == CLSID_AsyncReader {
        Some(QuartzClass::AsyncReader)
    } else if *clsid == CLSID_MemoryAllocator {
        Some(QuartzClass::MemoryAllocator)
    } else if *clsid == CLSID_FilterMapper {
        Some(QuartzClass::FilterMapper)
    } else if *clsid == CLSID_FilterMapper2 {
        Some(QuartzClass::FilterMapper2)
    } else if *clsid == CLSID_SeekingPassThru {
        Some(QuartzClass::SeekingPassThru)
    } else if *clsid == CLSID_VideoRenderer {
        Some(QuartzClass::VideoRenderer)
    } else if *clsid == CLSID_VideoRendererDefault {
        Some(QuartzClass::VideoRendererDefault)
    } else if *clsid == CLSID_VideoMixingRenderer {
        Some(QuartzClass::VideoMixingRenderer)
    } else if *clsid == CLSID_VideoMixingRenderer9 {
        Some(QuartzClass::VideoMixingRenderer9)
    } else if *clsid == CLSID_AllocPresenter {
        Some(QuartzClass::AllocPresenter)
    } else if *clsid == CLSID_DSoundRender {
        Some(QuartzClass::DSoundRender)
    } else if *clsid == CLSID_AudioRender {
        Some(QuartzClass::AudioRender)
    } else if *clsid == CLSID_AviSplitter {
        Some(QuartzClass::AviSplitter)
    } else if *clsid == CLSID_AVIDec {
        Some(QuartzClass::AviDec)
    } else if *clsid == CLSID_MPEG1Splitter {
        Some(QuartzClass::Mpeg1Splitter)
    } else if *clsid == CLSID_WAVEParser {
        Some(QuartzClass::WaveParser)
    } else if *clsid == CLSID_ACMWrapper {
        Some(QuartzClass::AcmWrapper)
    } else if *clsid == CLSID_Colour {
        Some(QuartzClass::Colour)
    } else if *clsid == CLSID_CMpegAudioCodec {
        Some(QuartzClass::MpegAudioCodec)
    } else if *clsid == CLSID_CMpegVideoCodec {
        Some(QuartzClass::MpegVideoCodec)
    } else {
        None
    }
}

unsafe fn instantiate_class(kind: QuartzClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    const RENDERER_FLAG: u32 = 0x0000_0001; // AM_FILTER_MISC_FLAGS_IS_RENDERER
    match kind {
        QuartzClass::SystemClock => create_system_clock(iid, out),
        QuartzClass::FilterGraph => create_filter_graph(CLSID_FilterGraph, iid, out),
        QuartzClass::FilterGraphNoThread => {
            create_filter_graph(CLSID_FilterGraphNoThread, iid, out)
        }
        QuartzClass::AsyncReader => create_async_reader(iid, out),
        QuartzClass::MemoryAllocator => create_memory_allocator(iid, out),
        QuartzClass::FilterMapper | QuartzClass::FilterMapper2 => create_filter_mapper(iid, out),
        QuartzClass::SeekingPassThru => create_seeking_passthru(iid, out),
        QuartzClass::VideoRenderer => create_standard_filter(
            CLSID_VideoRenderer,
            "Video Renderer",
            &[("In", PINDIR_INPUT)],
            RENDERER_FLAG,
            iid,
            out,
        ),
        QuartzClass::VideoRendererDefault => create_standard_filter(
            CLSID_VideoRendererDefault,
            "Video Renderer",
            &[("VMR Input0", PINDIR_INPUT)],
            RENDERER_FLAG,
            iid,
            out,
        ),
        QuartzClass::VideoMixingRenderer => create_standard_filter(
            CLSID_VideoMixingRenderer,
            "Video Mixing Renderer",
            &[("VMR Input0", PINDIR_INPUT)],
            RENDERER_FLAG,
            iid,
            out,
        ),
        QuartzClass::VideoMixingRenderer9 => create_standard_filter(
            CLSID_VideoMixingRenderer9,
            "Video Mixing Renderer 9",
            &[("VMR Input0", PINDIR_INPUT)],
            RENDERER_FLAG,
            iid,
            out,
        ),
        QuartzClass::AllocPresenter => create_standard_filter(
            CLSID_AllocPresenter,
            "VMR7 Allocator Presenter",
            &[],
            0,
            iid,
            out,
        ),
        QuartzClass::DSoundRender => create_standard_filter(
            CLSID_DSoundRender,
            "Default DirectSound Device",
            &[("Audio Input pin (rendered)", PINDIR_INPUT)],
            RENDERER_FLAG,
            iid,
            out,
        ),
        QuartzClass::AudioRender => create_standard_filter(
            CLSID_AudioRender,
            "Default WaveOut Device",
            &[("Audio Input pin (rendered)", PINDIR_INPUT)],
            RENDERER_FLAG,
            iid,
            out,
        ),
        QuartzClass::AviSplitter => create_standard_filter(
            CLSID_AviSplitter,
            "AVI Splitter",
            &[("input pin", PINDIR_INPUT), ("Stream 00", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::AviDec => create_standard_filter(
            CLSID_AVIDec,
            "AVI Decompressor",
            &[("XForm In", PINDIR_INPUT), ("XForm Out", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::Mpeg1Splitter => create_standard_filter(
            CLSID_MPEG1Splitter,
            "MPEG-I Stream Splitter",
            &[("Input", PINDIR_INPUT), ("Video", PINDIR_OUTPUT), ("Audio", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::WaveParser => create_standard_filter(
            CLSID_WAVEParser,
            "Wave Parser",
            &[("input pin", PINDIR_INPUT), ("output", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::AcmWrapper => create_standard_filter(
            CLSID_ACMWrapper,
            "ACM Wrapper",
            &[("In", PINDIR_INPUT), ("Out", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::Colour => create_standard_filter(
            CLSID_Colour,
            "Color Space Converter",
            &[("Input", PINDIR_INPUT), ("XForm Out", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::MpegAudioCodec => create_standard_filter(
            CLSID_CMpegAudioCodec,
            "MPEG Audio Decoder",
            &[("XForm In", PINDIR_INPUT), ("XForm Out", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QuartzClass::MpegVideoCodec => create_standard_filter(
            CLSID_CMpegVideoCodec,
            "MPEG Video Decoder",
            &[("XForm In", PINDIR_INPUT), ("XForm Out", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
    }
}

/// COM factory entry point for `ole32!CoCreateInstance` integration.
pub unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let kind = classify_clsid(clsid)?;
    if out.is_null() {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(instantiate_class(kind, iid, out))
}

struct QuartzClassFactoryInner {
    kind: QuartzClass,
}

unsafe extern "win64" fn qcf_qi(
    this: *mut ComObj<QuartzClassFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn qcf_create_instance(
    this: *mut ComObj<QuartzClassFactoryInner>,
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
    instantiate_class(ComObj::inner(this).kind, &iid, ppv)
}

unsafe extern "win64" fn qcf_lock_server(
    this: *mut ComObj<QuartzClassFactoryInner>,
    _lock: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn qcf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qcf_qi as *const () as usize,
            com_add_ref::<QuartzClassFactoryInner> as *const () as usize,
            com_release::<QuartzClassFactoryInner> as *const () as usize,
            qcf_create_instance as *const () as usize,
            qcf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DirectShow Error Formatting & Volume/dB Conversion Helpers
// ---------------------------------------------------------------------------

fn format_am_error_text(hr: HRESULT) -> String {
    let known = match hr {
        S_OK => Some("The operation completed successfully."),
        S_FALSE => Some("The operation completed with S_FALSE."),
        E_NOTIMPL => Some("Not implemented."),
        E_NOINTERFACE => Some("No such interface supported."),
        E_POINTER => Some("Invalid pointer."),
        E_ABORT => Some("Operation aborted."),
        E_FAIL => Some("Unspecified error."),
        E_INVALIDARG => Some("One or more arguments are invalid."),
        E_OUTOFMEMORY => Some("Ran out of memory."),
        VFW_E_INVALIDMEDIATYPE => Some("The specified media type is invalid."),
        VFW_E_INVALIDSUBTYPE => Some("The specified media subtype is invalid."),
        VFW_E_ALREADY_CONNECTED => Some("At least one of the pins involved in the operation is already connected."),
        VFW_E_NO_ACCEPTABLE_TYPES => Some("There is no common media type between these pins."),
        VFW_E_NOT_CONNECTED => Some("The operation cannot be performed because the pins are not connected."),
        VFW_E_NO_ALLOCATOR => Some("No buffer allocator is available."),
        VFW_E_BUFFER_NOTSET => Some("No buffer space has been set."),
        VFW_E_BUFFER_OVERFLOW => Some("The buffer is not big enough."),
        VFW_E_BADALIGN => Some("An invalid alignment was specified."),
        VFW_E_ALREADY_COMMITTED => Some("Cannot change allocated memory while the filter is active."),
        VFW_E_BUFFERS_OUTSTANDING => Some("One or more buffers are still active."),
        VFW_E_NOT_COMMITTED => Some("Cannot allocate a sample when the allocator is not active."),
        VFW_E_NO_CLOCK => Some("No reference clock is available."),
        VFW_E_NOT_FOUND => Some("An object or name was not found."),
        VFW_E_CANNOT_CONNECT => Some("No combination of intermediate filters could be found to make the connection."),
        VFW_E_CANNOT_RENDER => Some("No combination of filters could be found to render the stream."),
        VFW_E_NOT_STOPPED => Some("The operation could not be performed because the filter is not stopped."),
        VFW_E_NOT_PAUSED => Some("The operation could not be performed because the filter is not paused."),
        VFW_E_NOT_RUNNING => Some("The operation could not be performed because the filter is not running."),
        VFW_E_WRONG_STATE => Some("The operation could not be performed because the filter is in the wrong state."),
        VFW_E_TIMEOUT => Some("A time-out has expired."),
        VFW_E_INVALID_FILE_FORMAT => Some("The file format is invalid."),
        VFW_E_UNKNOWN_FILE_TYPE => Some("The media type of this file was not recognized."),
        VFW_E_CANNOT_LOAD_SOURCE_FILTER => Some("The source filter for this file could not be loaded."),
        VFW_E_UNSUPPORTED_STREAM => Some("Cannot play back the file: the format is not supported."),
        _ => None,
    };
    match known {
        Some(s) => s.to_string(),
        None => format!("Error: 0x{:08x}", hr as u32),
    }
}

// ---------------------------------------------------------------------------
// Exported DLL Functions (quartz.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AMGetErrorTextW(hr: HRESULT, buffer: LPWSTR, maxlen: u32) -> u32 {
    if buffer.is_null() || maxlen == 0 {
        return 0;
    }
    let msg = format_am_error_text(hr);
    let wide: Vec<u16> = msg.encode_utf16().collect();
    if wide.len() >= maxlen as usize {
        return 0;
    }
    for (i, &u) in wide.iter().enumerate() {
        std::ptr::write_unaligned(buffer.add(i), u);
    }
    std::ptr::write_unaligned(buffer.add(wide.len()), 0);
    wide.len() as u32
}

pub unsafe extern "win64" fn AMGetErrorTextA(hr: HRESULT, buffer: LPSTR, maxlen: u32) -> u32 {
    if buffer.is_null() || maxlen == 0 {
        return 0;
    }
    let msg = format_am_error_text(hr);
    let bytes = crate::strings::encode_cp(1252, &msg);
    if bytes.len() >= maxlen as usize {
        return 0;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
    }
    std::ptr::write_unaligned(buffer.add(bytes.len()), 0);
    bytes.len() as u32
}

/// Convert a linear DirectShow amplitude factor (`0..=65535`) to hundredths of dB (`-10000..=0`).
pub unsafe extern "win64" fn AmpFactorToDB(ampfactor: i32) -> i32 {
    if ampfactor <= 0 {
        return -10_000;
    }
    if ampfactor >= 0xFFFF {
        return 0;
    }
    let db = 2000.0 * (ampfactor as f64 / 65535.0).log10();
    (db.round() as i32).clamp(-10_000, 0)
}

/// Convert hundredths of dB (`-10000..=0`) to a linear DirectShow amplitude factor (`0..=65535`).
pub unsafe extern "win64" fn DBToAmpFactor(db: i32) -> i32 {
    if db <= -10_000 {
        return 0;
    }
    if db >= 0 {
        return 0xFFFF;
    }
    let linear = 65535.0 * 10.0f64.powf(db as f64 / 2000.0);
    (linear.round() as i32).clamp(0, 0xFFFF)
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    if clsid == proxy::CLSID {
        return proxy::class_object(rclsid, riid, ppv);
    }
    let Some(kind) = classify_clsid(&clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(qcf_vtable(), QuartzClassFactoryInner { kind });
    let hr = qcf_qi(cf, &iid, ppv);
    ComObj::release(cf);
    hr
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
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;
    use crate::misc::oleaut32::SysFreeString;

    unsafe fn co_create_via_factory(clsid: &Guid, iid: &Guid) -> *mut c_void {
        let mut cf: *mut c_void = std::ptr::null_mut();
        let hr = DllGetClassObject(
            clsid as *const Guid as *const u8,
            &IID_IClassFactory as *const Guid as *const u8,
            &mut cf,
        );
        assert_eq!(hr, S_OK);
        assert!(!cf.is_null());
        let mut obj: *mut c_void = std::ptr::null_mut();
        let chr = com_call_slot(cf, 3, 0, iid as *const Guid as u64, (&mut obj as *mut *mut c_void) as u64);
        com_call_release(cf);
        assert_eq!(chr, S_OK);
        assert!(!obj.is_null());
        obj
    }

    #[test]
    fn error_text_and_amp_db_roundtrip() {
        unsafe {
            let mut wbuf = [0u16; 128];
            let n = AMGetErrorTextW(VFW_E_NOT_CONNECTED, wbuf.as_mut_ptr(), wbuf.len() as u32);
            assert!(n > 0);
            let ws = crate::strings::from_wide(wbuf.as_ptr());
            assert!(ws.contains("not connected"));

            let mut abuf = [0u8; 128];
            let na = AMGetErrorTextA(0x8004_9999u32 as HRESULT, abuf.as_mut_ptr(), abuf.len() as u32);
            assert!(na > 0);
            let s = crate::strings::from_ansi(abuf.as_ptr());
            assert_eq!(s, "Error: 0x80049999");

            // Buffer too small / null checks
            assert_eq!(AMGetErrorTextA(S_OK, std::ptr::null_mut(), 16), 0);
            assert_eq!(AMGetErrorTextW(S_OK, wbuf.as_mut_ptr(), 2), 0);

            // AmpFactor <-> dB monotonicity
            assert_eq!(AmpFactorToDB(0), -10_000);
            assert_eq!(AmpFactorToDB(0xFFFF), 0);
            assert_eq!(DBToAmpFactor(-10_000), 0);
            assert_eq!(DBToAmpFactor(0), 0xFFFF);
            let mid = DBToAmpFactor(-600);
            assert!(mid > 30_000 && mid < 36_000);
            assert!((AmpFactorToDB(mid) - (-600)).abs() <= 2);
        }
    }

    #[test]
    fn system_clock_get_time_and_advise() {
        unsafe {
            let clk = co_create_via_factory(&CLSID_SystemClock, &IID_IReferenceClock);
            let mut t1 = 0i64;
            let mut t2 = 0i64;
            assert_eq!(com_call_slot(clk, 3, (&mut t1 as *mut i64) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(clk, 3, (&mut t2 as *mut i64) as u64, 0, 0), S_OK);
            assert!(t1 > 0 && t2 >= t1);

            // AdviseTime with immediate due time signals the Win32 event right away.
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            let mut cookie = 0usize;
            let hr = com_call_slot_raw(
                clk,
                4,
                &[t1 as u64, 0, ev as u64, (&mut cookie as *mut usize) as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_ne!(cookie, 0);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 500), WAIT_OBJECT_0);
            crate::kernel32::threads::CloseHandle(ev);
            com_call_release(clk);
        }
    }

    #[test]
    fn memory_allocator_and_media_sample_lifecycle() {
        unsafe {
            let alloc = co_create_via_factory(&CLSID_MemoryAllocator, &IID_IMemAllocator);
            // Commit before SetProperties fails
            assert_eq!(com_call_slot(alloc, 5, 0, 0, 0), VFW_E_BUFFER_NOTSET);

            let req = AllocatorProperties {
                c_buffers: 2,
                cb_buffer: 100,
                cb_align: 16,
                cb_prefix: 0,
            };
            let mut act = AllocatorProperties::default();
            assert_eq!(
                com_call_slot(
                    alloc,
                    3,
                    (&req as *const AllocatorProperties) as u64,
                    (&mut act as *mut AllocatorProperties) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(act.cb_buffer, 112); // rounded up to 16-byte alignment
            assert_eq!(com_call_slot(alloc, 5, 0, 0, 0), S_OK); // Commit

            let mut smp: *mut c_void = std::ptr::null_mut();
            let t0 = 1000i64;
            let t1 = 2000i64;
            let hr = com_call_slot_raw(
                alloc,
                7,
                &[
                    (&mut smp as *mut *mut c_void) as u64,
                    (&t0 as *const i64) as u64,
                    (&t1 as *const i64) as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!smp.is_null());

            let mut ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(com_call_slot(smp, 3, (&mut ptr as *mut *mut u8) as u64, 0, 0), S_OK);
            assert_eq!((ptr as usize) % 16, 0);
            assert_eq!(com_call_slot(smp, 4, 0, 0, 0), 112);
            assert_eq!(com_call_slot(smp, 12, 64, 0, 0), S_OK);
            assert_eq!(com_call_slot(smp, 11, 0, 0, 0), 64);
            assert_eq!(com_call_slot(smp, 12, 500, 0, 0), VFW_E_BUFFER_OVERFLOW);

            com_call_release(smp);
            assert_eq!(com_call_slot(alloc, 6, 0, 0, 0), S_OK); // Decommit
            com_call_release(alloc);
        }
    }

    #[test]
    fn filter_graph_multi_interface_and_async_reader() {
        unsafe {
            let fg = co_create_via_factory(&CLSID_FilterGraph, &IID_IGraphBuilder);

            // QI every major DirectShow control/media interface
            let mut mc: *mut c_void = std::ptr::null_mut();
            let mut ms: *mut c_void = std::ptr::null_mut();
            let mut mp: *mut c_void = std::ptr::null_mut();
            let mut me: *mut c_void = std::ptr::null_mut();
            let mut ba: *mut c_void = std::ptr::null_mut();
            let mut bv: *mut c_void = std::ptr::null_mut();
            let mut vw: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fg, &IID_IMediaControl, &mut mc), S_OK);
            assert_eq!(com_call_qi(fg, &IID_IMediaSeeking, &mut ms), S_OK);
            assert_eq!(com_call_qi(fg, &IID_IMediaPosition, &mut mp), S_OK);
            assert_eq!(com_call_qi(fg, &IID_IMediaEventEx, &mut me), S_OK);
            assert_eq!(com_call_qi(fg, &IID_IBasicAudio, &mut ba), S_OK);
            assert_eq!(com_call_qi(fg, &IID_IBasicVideo2, &mut bv), S_OK);
            assert_eq!(com_call_qi(fg, &IID_IVideoWindow, &mut vw), S_OK);

            // BasicAudio volume/balance validation
            assert_eq!(com_call_slot(ba, 7, (-1500i32) as u32 as u64, 0, 0), S_OK);
            let mut vol = 0i32;
            assert_eq!(com_call_slot(ba, 8, (&mut vol as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(vol, -1500);
            assert_eq!(com_call_slot(ba, 7, 100u64, 0, 0), E_INVALIDARG);

            // IMediaSeeking SetRate (bridged f64) + GetRate
            assert_eq!(com_call_slot_f64(ms, 17, 2.0), S_OK);
            let mut rate = 0.0f64;
            assert_eq!(com_call_slot(ms, 18, (&mut rate as *mut f64) as u64, 0, 0), S_OK);
            assert!((rate - 2.0).abs() < 1e-9);

            // IMediaPosition put_CurrentPosition (bridged f64) + get_CurrentPosition
            assert_eq!(com_call_slot_f64(mp, 8, 1.5), S_OK);
            let mut pos_s = 0.0f64;
            assert_eq!(com_call_slot(mp, 9, (&mut pos_s as *mut f64) as u64, 0, 0), S_OK);
            assert!((pos_s - 1.5).abs() < 1e-6);

            // IVideoWindow caption & position
            let cap: Vec<u16> = "TestWin\0".encode_utf16().collect();
            assert_eq!(com_call_slot(vw, 7, cap.as_ptr() as u64, 0, 0), S_OK);
            let mut bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(vw, 8, (&mut bstr as *mut *mut u16) as u64, 0, 0), S_OK);
            assert_eq!(crate::strings::from_wide(bstr), "TestWin");
            SysFreeString(bstr);

            // AddFilter + FindFilterByName + EnumFilters + Run/Pause/Stop
            let flt = co_create_via_factory(&CLSID_AsyncReader, &IID_IBaseFilter);
            let fname: Vec<u16> = "MySource\0".encode_utf16().collect();
            assert_eq!(com_call_slot(fg, 3, flt as u64, fname.as_ptr() as u64, 0), S_OK);
            let mut found: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(fg, 6, fname.as_ptr() as u64, (&mut found as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert_eq!(found, flt);
            com_call_release(found);

            assert_eq!(com_call_slot(mc, 7, 0, 0, 0), S_OK); // Run
            let mut state = -1i32;
            assert_eq!(com_call_slot(mc, 10, 0, (&mut state as *mut i32) as u64, 0), S_OK);
            assert_eq!(state, STATE_RUNNING);
            assert_eq!(com_call_slot(mc, 8, 0, 0, 0), S_OK); // Pause
            assert_eq!(com_call_slot(mc, 9, 0, 0, 0), S_OK); // Stop

            // Check Pause event queued on IMediaEventEx
            let mut code = 0i32;
            let mut p1 = 0isize;
            let mut p2 = 0isize;
            let ehr = com_call_slot_raw(
                me,
                8,
                &[
                    (&mut code as *mut i32) as u64,
                    (&mut p1 as *mut isize) as u64,
                    (&mut p2 as *mut isize) as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(ehr, S_OK);
            assert_eq!(code, EC_PAUSED);

            // QueryVendorInfo on filter
            let mut vendor: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(flt, 14, (&mut vendor as *mut *mut u16) as u64, 0, 0), S_OK);
            assert!(!vendor.is_null());
            CoTaskMemFree(vendor as *mut c_void);

            com_call_release(flt);
            com_call_release(vw);
            com_call_release(bv);
            com_call_release(ba);
            com_call_release(me);
            com_call_release(mp);
            com_call_release(ms);
            com_call_release(mc);
            com_call_release(fg);
        }
    }

    #[test]
    fn exports_and_filter_mapper_and_async_reader_file_io() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "quartz.dll").expect("quartz.dll missing");
        for name in [
            "AMGetErrorTextA",
            "AMGetErrorTextW",
            "AmpFactorToDB",
            "DBToAmpFactor",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing quartz export {name}");
        }

        unsafe {
            // Unknown CLSID & non-null outer error paths
            let mut out: *mut c_void = std::ptr::null_mut();
            let bogus = crate::com::guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                DllGetClassObject(&bogus as *const Guid as *const u8, &IID_IClassFactory as *const Guid as *const u8, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                create_instance(&CLSID_FilterGraph, &IID_IGraphBuilder, 0x1000 as *mut c_void, &mut out),
                Some(CLASS_E_NOAGGREGATION)
            );

            // IFilterMapper2::RegisterFilter + EnumMatchingFilters + UnregisterFilter
            let fm2 = co_create_via_factory(&CLSID_FilterMapper2, &IID_IFilterMapper2);
            let test_clsid = crate::com::guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            let fname: Vec<u16> = "TestFilterMapperItem\0".encode_utf16().collect();
            let hr = com_call_slot_raw(
                fm2,
                5,
                &[
                    (&test_clsid as *const Guid) as u64,
                    fname.as_ptr() as u64,
                    0,
                    (&Guid::ZERO as *const Guid) as u64,
                    0,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let mut enum_mk: *mut c_void = std::ptr::null_mut();
            let ehr = com_call_slot_raw(
                fm2,
                6,
                &[(&mut enum_mk as *mut *mut c_void) as u64, 0, 0, 0x0040_0000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            )
            .unwrap() as HRESULT;
            assert_eq!(ehr, S_OK);
            assert!(!enum_mk.is_null());
            let mut mk: *mut c_void = std::ptr::null_mut();
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(enum_mk, 3, 1, (&mut mk as *mut *mut c_void) as u64, (&mut fetched as *mut u32) as u64),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert!(!mk.is_null());
            com_call_release(mk);
            com_call_release(enum_mk);
            assert_eq!(
                com_call_slot(fm2, 4, (&Guid::ZERO as *const Guid) as u64, 0, (&test_clsid as *const Guid) as u64),
                S_OK
            );
            com_call_release(fm2);

            // CLSID_AsyncReader real file SyncRead + Length
            let dir = std::env::temp_dir().join("win32_rt_quartz_async_test");
            let _ = std::fs::create_dir_all(&dir);
            let host_file = dir.join("sample.bin");
            let payload = b"DIRECTSHOW_ASYNC_READER_OK_1234567890";
            std::fs::write(&host_file, payload).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test("Q:\\QuartzAsyncTest", &dir);

            let ar_flt = co_create_via_factory(&CLSID_AsyncReader, &IID_IBaseFilter);
            let mut fs: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ar_flt, &IID_IFileSourceFilter, &mut fs), S_OK);
            let win_file: Vec<u16> = "Q:\\QuartzAsyncTest\\sample.bin\0".encode_utf16().collect();
            assert_eq!(com_call_slot(fs, 3, win_file.as_ptr() as u64, 0, 0), S_OK);

            // Find output pin and QI IAsyncReader
            let pin_id: Vec<u16> = "Output\0".encode_utf16().collect();
            let mut pin: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(ar_flt, 11, pin_id.as_ptr() as u64, (&mut pin as *mut *mut c_void) as u64, 0), S_OK);
            let mut async_rd: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(pin, &IID_IAsyncReader, &mut async_rd), S_OK);
            let mut total = 0i64;
            let mut avail = 0i64;
            assert_eq!(
                com_call_slot(async_rd, 8, (&mut total as *mut i64) as u64, (&mut avail as *mut i64) as u64, 0),
                S_OK
            );
            assert_eq!(total as usize, payload.len());
            assert_eq!(avail as usize, payload.len());
            let mut buf = [0u8; 16];
            assert_eq!(com_call_slot(async_rd, 7, 11, 16, buf.as_mut_ptr() as u64), S_OK);
            assert_eq!(&buf, &payload[11..27]);

            com_call_release(async_rd);
            com_call_release(pin);
            com_call_release(fs);
            com_call_release(ar_flt);
            let _ = std::fs::remove_file(&host_file);
            let _ = std::fs::remove_dir(&dir);
        }
    }
}
