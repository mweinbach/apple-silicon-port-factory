//! Comprehensive unit tests for `mfreadwrite.dll!MFCreateSinkWriterFromURL`
//! (`IMFSinkWriter` / `IMFSinkWriterEx`), Apple VideoToolbox H.264/HEVC encoding,
//! Apple AudioToolbox AAC-LC encoding, and ISO BMFF MP4 / RIFF WAVE / RIFF AVI muxing.

mod media_sink;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid, read_guid,
    register_vtable, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::mfplat::{
    IID_IMFDXGIDeviceManager, MFCreate2DMediaBuffer, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MF_E_INVALIDINDEX, MF_E_INVALIDREQUEST,
    MF_E_INVALIDSTREAMNUMBER, MF_E_UNSUPPORTED_SERVICE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_OK, TRUE};

use super::{
    E_ACCESSDENIED, IID_IMFByteStream, IID_IMFSinkWriter, IID_IMFSinkWriterCallback,
    IID_IMFSinkWriterEx,
    MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM, MFCreateSinkWriterFromURL,
    MFMediaType_Audio, MFMediaType_Video, MFSampleExtension_CleanPoint,
    MFTranscodeContainerType_AVI, MFTranscodeContainerType_MPEG4, MFTranscodeContainerType_WAVE,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoFormat_RGB32,
    MF_E_NOT_INITIALIZED, MF_E_SINK_NO_STREAMS, MF_E_TOPO_CODEC_NOT_FOUND,
    MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_READWRITE_ENABLE_AUTOFINALIZE, MF_SINK_WRITER_ALL_STREAMS, MF_SINK_WRITER_ASYNC_CALLBACK,
    MF_SINK_WRITER_D3D_MANAGER, MF_SINK_WRITER_MEDIASINK, MF_TRANSCODE_CONTAINERTYPE,
    MfSinkWriterStatistics,
};

// ============================================================================
// Helper: UTF-16 & IMFAttributes / IMFSample builders
// ============================================================================

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

unsafe fn set_guid(attrs: *mut c_void, key: &Guid, val: &Guid) {
    // IMFAttributes::SetGUID is slot 24.
    let hr = com_call_slot(
        attrs,
        24,
        (key as *const Guid) as u64,
        (val as *const Guid) as u64,
        0,
    );
    assert_eq!(hr, S_OK);
}

unsafe fn set_u32(attrs: *mut c_void, key: &Guid, val: u32) {
    // IMFAttributes::SetUINT32 is slot 21.
    let hr = com_call_slot(attrs, 21, (key as *const Guid) as u64, val as u64, 0);
    assert_eq!(hr, S_OK);
}

unsafe fn set_u64(attrs: *mut c_void, key: &Guid, val: u64) {
    // IMFAttributes::SetUINT64 is slot 22.
    let hr = com_call_slot(attrs, 22, (key as *const Guid) as u64, val, 0);
    assert_eq!(hr, S_OK);
}

unsafe fn set_unknown(attrs: *mut c_void, key: &Guid, unk: *mut c_void) {
    // IMFAttributes::SetUnknown is slot 27.
    let hr = com_call_slot(attrs, 27, (key as *const Guid) as u64, unk as u64, 0);
    assert_eq!(hr, S_OK);
}

unsafe fn set_blob(attrs: *mut c_void, key: &Guid, blob: &[u8]) {
    // IMFAttributes::SetBlob is slot 26.
    let hr = com_call_slot(
        attrs,
        26,
        (key as *const Guid) as u64,
        blob.as_ptr() as u64,
        blob.len() as u64,
    );
    assert_eq!(hr, S_OK);
}

unsafe fn make_video_mt(subtype: &Guid, w: u32, h: u32, fps: u32, bitrate: u32) -> *mut c_void {
    let mut mt: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateMediaType(&mut mt), S_OK);
    set_guid(mt, &MF_MT_MAJOR_TYPE, &MFMediaType_Video);
    set_guid(mt, &MF_MT_SUBTYPE, subtype);
    set_u64(mt, &MF_MT_FRAME_SIZE, pack_u32_pair(w, h));
    set_u64(mt, &MF_MT_FRAME_RATE, pack_u32_pair(fps, 1));
    if bitrate > 0 {
        set_u32(mt, &MF_MT_AVG_BITRATE, bitrate);
    }
    mt
}

unsafe fn make_audio_mt(
    subtype: &Guid,
    sample_rate: u32,
    channels: u32,
    bits_per_sample: u32,
    bitrate: u32,
) -> *mut c_void {
    let mut mt: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateMediaType(&mut mt), S_OK);
    set_guid(mt, &MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
    set_guid(mt, &MF_MT_SUBTYPE, subtype);
    set_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate);
    set_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS, channels);
    if bits_per_sample > 0 {
        set_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE, bits_per_sample);
    }
    if bitrate > 0 {
        set_u32(mt, &MF_MT_AVG_BITRATE, bitrate);
    }
    mt
}

unsafe fn make_sample_1d(
    data: &[u8],
    pts_100ns: i64,
    dur_100ns: i64,
    clean_point: bool,
) -> *mut c_void {
    let mut sample: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateSample(&mut sample), S_OK);
    let mut buf: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateMemoryBuffer(data.len().max(1) as u32, &mut buf), S_OK);
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    assert_eq!(
        com_call_slot(
            buf,
            3,
            (&mut ptr as *mut *mut u8) as u64,
            (&mut max_len as *mut u32) as u64,
            (&mut cur_len as *mut u32) as u64,
        ),
        S_OK
    );
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    }
    assert_eq!(com_call_slot(buf, 4, 0, 0, 0), S_OK); // Unlock
    assert_eq!(com_call_slot(buf, 6, data.len() as u64, 0, 0), S_OK); // SetCurrentLength
    assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK); // AddBuffer
    com_call_release(buf);
    assert_eq!(com_call_slot(sample, 36, pts_100ns as u64, 0, 0), S_OK); // SetSampleTime
    assert_eq!(com_call_slot(sample, 38, dur_100ns as u64, 0, 0), S_OK); // SetSampleDuration
    if clean_point {
        set_u32(sample, &MFSampleExtension_CleanPoint, 1);
    }
    sample
}

unsafe fn make_sample_2d_bottom_up_bgra(
    w: u32,
    h: u32,
    seed: u8,
    pts_100ns: i64,
    dur_100ns: i64,
) -> *mut c_void {
    let mut sample: *mut c_void = std::ptr::null_mut();
    assert_eq!(MFCreateSample(&mut sample), S_OK);
    let mut buf: *mut c_void = std::ptr::null_mut();
    // 21 == D3DFMT_A8R8G8B8 (32-bit BGRA), bottom_up = TRUE.
    assert_eq!(MFCreate2DMediaBuffer(w, h, 21, TRUE, &mut buf), S_OK);
    let mut buf2d: *mut c_void = std::ptr::null_mut();
    assert_eq!(
        com_call_qi(buf, &crate::misc::mfplat::IID_IMF2DBuffer, &mut buf2d),
        S_OK
    );
    let mut scan0: *mut u8 = std::ptr::null_mut();
    let mut pitch: i32 = 0;
    assert_eq!(
        com_call_slot(
            buf2d,
            3,
            (&mut scan0 as *mut *mut u8) as u64,
            (&mut pitch as *mut i32) as u64,
            0,
        ),
        S_OK
    );
    assert_eq!(pitch, -((w * 4) as i32));
    for y in 0..h as isize {
        let row = scan0.offset(y * pitch as isize);
        for x in 0..w as usize {
            *row.add(x * 4) = ((x as u8).wrapping_add(seed)) ^ 0x40;
            *row.add(x * 4 + 1) = ((y as u8).wrapping_mul(3)).wrapping_add(seed);
            *row.add(x * 4 + 2) = seed.wrapping_mul(17);
            *row.add(x * 4 + 3) = 255;
        }
    }
    assert_eq!(com_call_slot(buf2d, 4, 0, 0, 0), S_OK); // Unlock2D
    com_call_release(buf2d);
    assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK);
    com_call_release(buf);
    assert_eq!(com_call_slot(sample, 36, pts_100ns as u64, 0, 0), S_OK);
    assert_eq!(com_call_slot(sample, 38, dur_100ns as u64, 0, 0), S_OK);
    sample
}

fn fill_bgra_frame(w: usize, h: usize, seed: u8) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            out[i] = (x as u8).wrapping_add(seed);
            out[i + 1] = (y as u8).wrapping_add(seed.wrapping_mul(2));
            out[i + 2] = seed.wrapping_mul(7).wrapping_add(32);
            out[i + 3] = 255;
        }
    }
    out
}

fn fill_nv12_frame(w: usize, h: usize, seed: u8) -> Vec<u8> {
    let uv_h = h / 2;
    let mut out = vec![0u8; w * h + w * uv_h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = 32u8.wrapping_add(((x + y) as u8).wrapping_add(seed) & 0x7F);
        }
    }
    for i in 0..(w * uv_h) {
        out[w * h + i] = if (i & 1) == 0 {
            110u8.wrapping_add(seed & 0x1F)
        } else {
            145u8.wrapping_sub(seed & 0x1F)
        };
    }
    out
}

fn fill_pcm16_sine(sample_rate: u32, channels: usize, frames: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(frames * channels * 2);
    for n in 0..frames {
        let t = (n as f64) / (sample_rate as f64);
        let s = (2.0 * std::f64::consts::PI * 440.0 * t).sin();
        let v = (s * 16000.0) as i16;
        for _ in 0..channels {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

// ============================================================================
// Mock COM objects: IMFByteStream, IMFSinkWriterCallback, IMFDXGIDeviceManager
// ============================================================================

struct MockByteStreamState {
    caps: u32,
    data: Vec<u8>,
    pos: usize,
    flushed: bool,
    seek_calls: u32,
}

#[repr(C)]
struct MockByteStream {
    vtbl: *const usize,
    refs: AtomicU32,
    live_counter: Arc<AtomicU32>,
    state: Arc<Mutex<MockByteStreamState>>,
}

impl Drop for MockByteStream {
    fn drop(&mut self) {
        self.live_counter.fetch_sub(1, Ordering::AcqRel);
    }
}

impl MockByteStream {
    fn new(
        caps: u32,
        initial_prefix: &[u8],
    ) -> (*mut c_void, Arc<Mutex<MockByteStreamState>>, Arc<AtomicU32>) {
        let state = Arc::new(Mutex::new(MockByteStreamState {
            caps,
            data: initial_prefix.to_vec(),
            pos: initial_prefix.len(),
            flushed: false,
            seek_calls: 0,
        }));
        let live = Arc::new(AtomicU32::new(1));
        let obj = Box::into_raw(Box::new(MockByteStream {
            vtbl: mock_bs_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            live_counter: live.clone(),
            state: state.clone(),
        }));
        (obj as *mut c_void, state, live)
    }
}

unsafe extern "win64" fn mbs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let obj = &*(this as *const MockByteStream);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFByteStream {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn mbs_add_ref(this: usize) -> u32 {
    let obj = &*(this as *const MockByteStream);
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mbs_release(this: usize) -> u32 {
    let obj = &*(this as *const MockByteStream);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut MockByteStream));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mbs_get_caps(this: usize, out: *mut u32) -> HRESULT {
    let obj = &*(this as *const MockByteStream);
    let st = obj.state.lock().unwrap();
    std::ptr::write_unaligned(out, st.caps);
    S_OK
}

unsafe extern "win64" fn mbs_get_current_pos(this: usize, out: *mut u64) -> HRESULT {
    let obj = &*(this as *const MockByteStream);
    let st = obj.state.lock().unwrap();
    std::ptr::write_unaligned(out, st.pos as u64);
    S_OK
}

unsafe extern "win64" fn mbs_write(
    this: usize,
    pb: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    let obj = &*(this as *const MockByteStream);
    let mut st = obj.state.lock().unwrap();
    let src = if cb == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(pb, cb as usize)
    };
    let end = st.pos + src.len();
    if end > st.data.len() {
        st.data.resize(end, 0);
    }
    let pos = st.pos;
    st.data[pos..end].copy_from_slice(src);
    st.pos = end;
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, cb);
    }
    S_OK
}

unsafe extern "win64" fn mbs_seek(
    this: usize,
    origin: u32,
    offset: i64,
    _flags: u32,
    out_pos: *mut u64,
) -> HRESULT {
    let obj = &*(this as *const MockByteStream);
    let mut st = obj.state.lock().unwrap();
    st.seek_calls += 1;
    if (st.caps & 0x4) == 0 {
        return E_NOTIMPL;
    }
    let next = match origin {
        0 => offset as isize,
        1 => (st.pos as isize) + (offset as isize),
        _ => return E_INVALIDARG,
    };
    if next < 0 {
        return E_INVALIDARG;
    }
    st.pos = next as usize;
    if !out_pos.is_null() {
        std::ptr::write_unaligned(out_pos, st.pos as u64);
    }
    S_OK
}

unsafe extern "win64" fn mbs_flush(this: usize) -> HRESULT {
    let obj = &*(this as *const MockByteStream);
    obj.state.lock().unwrap().flushed = true;
    S_OK
}

unsafe extern "win64" fn mbs_not_impl(_this: usize) -> HRESULT {
    E_NOTIMPL
}

fn mock_bs_vtable() -> &'static [usize; 18] {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mbs_qi as *const () as usize,              // 0 QueryInterface
            mbs_add_ref as *const () as usize,         // 1 AddRef
            mbs_release as *const () as usize,         // 2 Release
            mbs_get_caps as *const () as usize,        // 3 GetCapabilities
            mbs_not_impl as *const () as usize,        // 4 GetLength
            mbs_not_impl as *const () as usize,        // 5 SetLength
            mbs_get_current_pos as *const () as usize, // 6 GetCurrentPosition
            mbs_not_impl as *const () as usize,        // 7 SetCurrentPosition
            mbs_not_impl as *const () as usize,        // 8 IsEndOfStream
            mbs_not_impl as *const () as usize,        // 9 Read
            mbs_not_impl as *const () as usize,        // 10 BeginRead
            mbs_not_impl as *const () as usize,        // 11 EndRead
            mbs_write as *const () as usize,           // 12 Write
            mbs_not_impl as *const () as usize,        // 13 BeginWrite
            mbs_not_impl as *const () as usize,        // 14 EndWrite
            mbs_seek as *const () as usize,            // 15 Seek
            mbs_flush as *const () as usize,           // 16 Flush
            mbs_not_impl as *const () as usize,        // 17 Close
        ])
    })
}

struct MockCallbackLog {
    markers: Vec<(u32, usize)>,
    finalized_hr: Option<HRESULT>,
    marker_after_finalize: bool,
    reentrant_stats_hr: Option<HRESULT>,
    writer_ptr: usize,
}

#[repr(C)]
struct MockCallback {
    vtbl: *const usize,
    refs: AtomicU32,
    live_counter: Arc<AtomicU32>,
    log: Arc<Mutex<MockCallbackLog>>,
}

impl Drop for MockCallback {
    fn drop(&mut self) {
        self.live_counter.fetch_sub(1, Ordering::AcqRel);
    }
}

impl MockCallback {
    fn new() -> (*mut c_void, Arc<Mutex<MockCallbackLog>>, Arc<AtomicU32>) {
        let log = Arc::new(Mutex::new(MockCallbackLog {
            markers: Vec::new(),
            finalized_hr: None,
            marker_after_finalize: false,
            reentrant_stats_hr: None,
            writer_ptr: 0,
        }));
        let live = Arc::new(AtomicU32::new(1));
        let obj = Box::into_raw(Box::new(MockCallback {
            vtbl: mock_cb_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            live_counter: live.clone(),
            log: log.clone(),
        }));
        (obj as *mut c_void, log, live)
    }
}

unsafe extern "win64" fn mcb_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let obj = &*(this as *const MockCallback);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFSinkWriterCallback {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn mcb_add_ref(this: usize) -> u32 {
    let obj = &*(this as *const MockCallback);
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mcb_release(this: usize) -> u32 {
    let obj = &*(this as *const MockCallback);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut MockCallback));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mcb_on_finalize(this: usize, hr_status: HRESULT) -> HRESULT {
    let obj = &*(this as *const MockCallback);
    obj.log.lock().unwrap().finalized_hr = Some(hr_status);
    S_OK
}

unsafe extern "win64" fn mcb_on_marker(
    this: usize,
    stream_idx: u32,
    pv_context: *const c_void,
) -> HRESULT {
    let obj = &*(this as *const MockCallback);
    let writer_ptr = {
        let mut g = obj.log.lock().unwrap();
        if g.finalized_hr.is_some() {
            g.marker_after_finalize = true;
        }
        g.markers.push((stream_idx, pv_context as usize));
        g.writer_ptr
    };
    // Prove re-entrant GetStatistics inside OnMarker does not deadlock.
    if writer_ptr != 0 {
        let mut stats = MfSinkWriterStatistics {
            cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
            ..Default::default()
        };
        let hr = com_call_slot(
            writer_ptr as *mut c_void,
            13,
            stream_idx as u64,
            (&mut stats as *mut MfSinkWriterStatistics) as u64,
            0,
        );
        obj.log.lock().unwrap().reentrant_stats_hr = Some(hr);
    }
    S_OK
}

fn mock_cb_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mcb_qi as *const () as usize,
            mcb_add_ref as *const () as usize,
            mcb_release as *const () as usize,
            mcb_on_finalize as *const () as usize,
            mcb_on_marker as *const () as usize,
        ])
    })
}

#[repr(C)]
struct MockD3dManager {
    vtbl: *const usize,
    refs: AtomicU32,
    live_counter: Arc<AtomicU32>,
}

impl Drop for MockD3dManager {
    fn drop(&mut self) {
        self.live_counter.fetch_sub(1, Ordering::AcqRel);
    }
}

impl MockD3dManager {
    fn new() -> (*mut c_void, Arc<AtomicU32>) {
        let live = Arc::new(AtomicU32::new(1));
        let obj = Box::into_raw(Box::new(MockD3dManager {
            vtbl: mock_d3dmgr_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            live_counter: live.clone(),
        }));
        (obj as *mut c_void, live)
    }
}

unsafe extern "win64" fn md3d_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    let obj = &*(this as *const MockD3dManager);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFDXGIDeviceManager {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn md3d_add_ref(this: usize) -> u32 {
    (&*(this as *const MockD3dManager))
        .refs
        .fetch_add(1, Ordering::AcqRel)
        + 1
}

unsafe extern "win64" fn md3d_release(this: usize) -> u32 {
    let obj = &*(this as *const MockD3dManager);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut MockD3dManager));
        0
    } else {
        prev - 1
    }
}

fn mock_d3dmgr_vtable() -> &'static [usize; 3] {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            md3d_qi as *const () as usize,
            md3d_add_ref as *const () as usize,
            md3d_release as *const () as usize,
        ])
    })
}

// ============================================================================
// ISO BMFF MP4 box inspection helpers for tests
// ============================================================================

#[derive(Debug)]
struct Mp4Box<'a> {
    fourcc: [u8; 4],
    offset: usize,
    total_size: usize,
    payload: &'a [u8],
}

fn parse_mp4_boxes(data: &[u8]) -> Vec<Mp4Box<'_>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 8 <= data.len() {
        let size32 = u32::from_be_bytes(data[off..off + 4].try_into().unwrap()) as usize;
        let fourcc: [u8; 4] = data[off + 4..off + 8].try_into().unwrap();
        let (hdr, total) = if size32 == 1 {
            assert!(off + 16 <= data.len(), "truncated extended MP4 box");
            let sz64 = u64::from_be_bytes(data[off + 8..off + 16].try_into().unwrap()) as usize;
            (16usize, sz64)
        } else if size32 == 0 {
            (8usize, data.len() - off)
        } else {
            (8usize, size32)
        };
        assert!(total >= hdr && off + total <= data.len(), "invalid MP4 box size for {:?}", fourcc);
        out.push(Mp4Box {
            fourcc,
            offset: off,
            total_size: total,
            payload: &data[off + hdr..off + total],
        });
        off += total;
    }
    assert_eq!(off, data.len(), "trailing unparsed bytes in MP4 container");
    out
}

fn find_box<'a>(boxes: &'a [Mp4Box<'a>], fourcc: &[u8; 4]) -> Option<&'a Mp4Box<'a>> {
    boxes.iter().find(|b| &b.fourcc == fourcc)
}

// ============================================================================
// Tests
// ============================================================================

#[test]
fn mfreadwrite_export_registered_and_validation_errors() {
    assert!(crate::lookup("mfreadwrite.dll", "MFCreateSinkWriterFromURL").is_some());

    unsafe {
        // Null out pointer -> E_POINTER
        assert_eq!(
            MFCreateSinkWriterFromURL(
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            E_POINTER
        );

        // Both URL and byte stream missing -> E_INVALIDARG
        let mut sw: *mut c_void = 0x1234 as *mut c_void;
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sw),
            E_INVALIDARG
        );
        assert!(sw.is_null());

        // Blank URL with no byte stream -> E_INVALIDARG
        let blank = wide("   ");
        assert_eq!(
            MFCreateSinkWriterFromURL(blank.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sw),
            E_INVALIDARG
        );

        // Unsupported file extension -> MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        let bad_ext = wide("Z:\\tmp\\clip.unknownext");
        assert_eq!(
            MFCreateSinkWriterFromURL(bad_ext.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sw),
            MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        );

        // Unsupported explicit container GUID -> MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        let (bs, _st, bs_live) = MockByteStream::new(0x2 | 0x4, &[]);
        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 2), S_OK);
        let bogus_container = guid("11111111-2222-3333-4444-555555555555");
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &bogus_container);
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        );
        com_call_release(attrs);
        com_call_release(bs);
        assert_eq!(bs_live.load(Ordering::Acquire), 0);

        // Read-only byte stream (IS_READABLE=0x1, no IS_WRITABLE=0x2) -> E_ACCESSDENIED
        let (ro_bs, _ro_st, ro_live) = MockByteStream::new(0x1 | 0x4, &[]);
        let mp4_url = wide("out.mp4");
        assert_eq!(
            MFCreateSinkWriterFromURL(mp4_url.as_ptr(), ro_bs, std::ptr::null_mut(), &mut sw),
            E_ACCESSDENIED
        );
        com_call_release(ro_bs);
        assert_eq!(ro_live.load(Ordering::Acquire), 0);

        // Protected native file path -> E_ACCESSDENIED (must not create file)
        let tmp_dir = std::env::temp_dir();
        crate::path::add_mount("W:\\", &tmp_dir);
        let protected_name = format!("mfreadwrite_protected_{}.mp4", std::process::id());
        let protected_host = tmp_dir.join(&protected_name);
        let _ = std::fs::remove_file(&protected_host);
        crate::path::protect_native_file(&protected_host);
        let protected_win = wide(&format!("W:\\{protected_name}"));
        assert_eq!(
            MFCreateSinkWriterFromURL(
                protected_win.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sw
            ),
            E_ACCESSDENIED
        );
        assert!(!protected_host.exists());

        // Create valid MP4 writer and test lifecycle & state-machine error codes.
        let (bs2, _st2, bs2_live) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(mp4_url.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);

        // QI for IMFSinkWriter, IMFSinkWriterEx, IUnknown, and bogus IID.
        let mut sw_base: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(sw, &IID_IMFSinkWriter, &mut sw_base), S_OK);
        assert_eq!(sw_base, sw);
        com_call_release(sw_base);
        let mut sw_ex: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(sw, &IID_IMFSinkWriterEx, &mut sw_ex), S_OK);
        assert_eq!(sw_ex, sw);
        com_call_release(sw_ex);
        let mut nope: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(sw, &bogus_container, &mut nope), E_NOINTERFACE);
        assert!(nope.is_null());

        // BeginWriting with 0 streams -> MF_E_SINK_NO_STREAMS
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), MF_E_SINK_NO_STREAMS);
        // Finalize before BeginWriting -> MF_E_INVALIDREQUEST
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), MF_E_INVALIDREQUEST);
        // Flush / SendStreamTick / NotifyEndOfSegment / PlaceMarker before BeginWriting -> MF_E_NOT_INITIALIZED
        assert_eq!(com_call_slot(sw, 7, 0, 100, 0), MF_E_NOT_INITIALIZED);
        assert_eq!(com_call_slot(sw, 8, 0, 0, 0), MF_E_NOT_INITIALIZED);
        assert_eq!(com_call_slot(sw, 9, 0, 0, 0), MF_E_NOT_INITIALIZED);
        assert_eq!(com_call_slot(sw, 10, 0, 0, 0), MF_E_NOT_INITIALIZED);

        // Unsupported codec -> MF_E_TOPO_CODEC_NOT_FOUND
        let bad_vid = make_video_mt(&bogus_container, 64, 64, 30, 0);
        let mut idx = 99u32;
        assert_eq!(
            com_call_slot(sw, 3, bad_vid as u64, (&mut idx as *mut u32) as u64, 0),
            MF_E_TOPO_CODEC_NOT_FOUND
        );
        com_call_release(bad_vid);

        // Add valid H.264 stream, test GetTransformForStream & GetServiceForStream & BeginWriting.
        let h264_mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        assert_eq!(
            com_call_slot(sw, 3, h264_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        assert_eq!(idx, 0);

        let mut cat = Guid::ZERO;
        let mut xform: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot_raw(
                sw,
                14,
                &[
                    0,
                    0,
                    (&mut cat as *mut Guid) as u64,
                    (&mut xform as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT,
            MF_E_INVALIDINDEX
        );
        assert_eq!(
            com_call_slot_raw(
                sw,
                14,
                &[
                    5,
                    0,
                    (&mut cat as *mut Guid) as u64,
                    (&mut xform as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT,
            MF_E_INVALIDSTREAMNUMBER
        );

        let mut svc_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot_raw(
                sw,
                12,
                &[
                    MF_SINK_WRITER_MEDIASINK as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    (&IID_IMFDXGIDeviceManager as *const Guid) as u64,
                    (&mut svc_out as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT,
            MF_E_UNSUPPORTED_SERVICE
        );

        // WriteSample before BeginWriting -> MF_E_NOT_INITIALIZED
        let dummy_sample = make_sample_1d(&[1, 2, 3, 4], 0, 333_333, true);
        assert_eq!(
            com_call_slot(sw, 6, 0, dummy_sample as u64, 0),
            MF_E_NOT_INITIALIZED
        );
        com_call_release(dummy_sample);

        // BeginWriting succeeds, AddStream after BeginWriting fails, PlaceMarker without callback fails.
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(sw, 3, h264_mt as u64, (&mut idx as *mut u32) as u64, 0),
            MF_E_INVALIDREQUEST
        );
        com_call_release(h264_mt);
        assert_eq!(com_call_slot(sw, 8, 0, 0x100, 0), MF_E_INVALIDREQUEST);

        // GetStatistics with cb too small -> E_INVALIDARG
        let mut small_stats = MfSinkWriterStatistics {
            cb: 16,
            ..Default::default()
        };
        assert_eq!(
            com_call_slot(
                sw,
                13,
                0,
                (&mut small_stats as *mut MfSinkWriterStatistics) as u64,
                0,
            ),
            E_INVALIDARG
        );

        // Unaligned MfSinkWriterStatistics pointer -> S_OK
        let mut raw_unaligned = [0u8; std::mem::size_of::<MfSinkWriterStatistics>() + 8];
        let unaligned_ptr = raw_unaligned.as_mut_ptr().add(1) as *mut MfSinkWriterStatistics;
        std::ptr::write_unaligned(
            unaligned_ptr as *mut u32,
            std::mem::size_of::<MfSinkWriterStatistics>() as u32,
        );
        assert_eq!(
            com_call_slot(sw, 13, 0, unaligned_ptr as u64, 0),
            S_OK
        );
        let read_back = std::ptr::read_unaligned(unaligned_ptr);
        assert_eq!(read_back.cb, 112);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        // Double Finalize -> MF_E_INVALIDREQUEST
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), MF_E_INVALIDREQUEST);
        com_call_release(sw);
        assert_eq!(bs2_live.load(Ordering::Acquire), 0);
    }
}

#[test]
fn mp4_h264_videotoolbox_from_rgb32_1d_and_bottom_up_2d_buffer() {
    unsafe {
        let (bs, bs_state, bs_live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("capture.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let w = 128u32;
        let h = 96u32;
        let out_mt = make_video_mt(&MFVideoFormat_H264, w, h, 30, 800_000);
        let mut stream_idx = u32::MAX;
        assert_eq!(
            com_call_slot(sw, 3, out_mt as u64, (&mut stream_idx as *mut u32) as u64, 0),
            S_OK
        );
        assert_eq!(stream_idx, 0);
        com_call_release(out_mt);

        let in_mt = make_video_mt(&MFVideoFormat_RGB32, w, h, 30, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        let frame_dur = 333_333i64;
        // 2 frames via 1D MFCreateMemoryBuffer (must NOT over-read via Lock2D!)
        for i in 0..2 {
            let pixels = fill_bgra_frame(w as usize, h as usize, (i * 31) as u8);
            let sample = make_sample_1d(&pixels, i * frame_dur, frame_dur, i == 0);
            assert_eq!(com_call_slot(sw, 6, 0, sample as u64, 0), S_OK);
            com_call_release(sample);
        }
        // 2 frames via bottom-up 2D MFCreate2DMediaBuffer (negative pitch Lock2D path)
        for i in 2..4 {
            let sample =
                make_sample_2d_bottom_up_bgra(w, h, (i * 47) as u8, i * frame_dur, frame_dur);
            assert_eq!(com_call_slot(sw, 6, 0, sample as u64, 0), S_OK);
            com_call_release(sample);
        }

        assert_eq!(com_call_slot(sw, 7, 0, (4 * frame_dur) as u64, 0), S_OK); // SendStreamTick
        assert_eq!(com_call_slot(sw, 9, 0, 0, 0), S_OK); // NotifyEndOfSegment (drains)
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK); // Finalize

        let mut stats = MfSinkWriterStatistics {
            cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
            ..Default::default()
        };
        assert_eq!(
            com_call_slot(sw, 13, 0, (&mut stats as *mut MfSinkWriterStatistics) as u64, 0),
            S_OK
        );
        assert_eq!(stats.qw_num_samples_received, 4);
        assert_eq!(stats.qw_num_samples_encoded, 4);
        assert_eq!(stats.qw_num_samples_processed, 4);
        assert_eq!(stats.qw_num_stream_ticks_received, 1);
        assert_eq!(stats.ll_last_stream_tick_received, 4 * frame_dur);
        assert!(stats.qw_byte_count_processed > 64);

        // Post-finalize WriteSample must fail with MF_E_INVALIDREQUEST.
        let late = make_sample_1d(&[0u8; 4], 5 * frame_dur, frame_dur, false);
        assert_eq!(com_call_slot(sw, 6, 0, late as u64, 0), MF_E_INVALIDREQUEST);
        com_call_release(late);

        com_call_release(sw);
        assert_eq!(bs_live.load(Ordering::Acquire), 0);

        let st = bs_state.lock().unwrap();
        assert!(st.flushed);
        let top = parse_mp4_boxes(&st.data);
        let ftyp = find_box(&top, b"ftyp").expect("missing ftyp");
        assert_eq!(&ftyp.payload[0..4], b"isom");
        let mdat = find_box(&top, b"mdat").expect("missing mdat");
        assert!(mdat.payload.len() >= stats.qw_byte_count_processed as usize);
        let moov = find_box(&top, b"moov").expect("missing moov");
        let moov_children = parse_mp4_boxes(moov.payload);
        assert!(find_box(&moov_children, b"mvhd").is_some());
        let trak = find_box(&moov_children, b"trak").expect("missing trak");
        let trak_children = parse_mp4_boxes(trak.payload);
        let mdia = find_box(&trak_children, b"mdia").expect("missing mdia");
        let mdia_children = parse_mp4_boxes(mdia.payload);
        let hdlr = find_box(&mdia_children, b"hdlr").expect("missing hdlr");
        assert_eq!(&hdlr.payload[8..12], b"vide");
        let minf = find_box(&mdia_children, b"minf").expect("missing minf");
        let minf_children = parse_mp4_boxes(minf.payload);
        let stbl = find_box(&minf_children, b"stbl").expect("missing stbl");
        let stbl_children = parse_mp4_boxes(stbl.payload);

        let stsd = find_box(&stbl_children, b"stsd").expect("missing stsd");
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let avc1 = find_box(&entries, b"avc1").expect("missing avc1");
        let avc1_sub = parse_mp4_boxes(&avc1.payload[78..]);
        let avcc = find_box(&avc1_sub, b"avcC").expect("missing avcC from VideoToolbox");
        assert!(avcc.payload.len() >= 10);
        assert_eq!(avcc.payload[0], 1); // configurationVersion = 1

        let stsz = find_box(&stbl_children, b"stsz").expect("missing stsz");
        let sample_count = u32::from_be_bytes(stsz.payload[8..12].try_into().unwrap());
        assert_eq!(sample_count, 4);
        let stco = find_box(&stbl_children, b"stco").expect("missing stco");
        let chunk_count = u32::from_be_bytes(stco.payload[4..8].try_into().unwrap());
        assert_eq!(chunk_count, 4);
        for i in 0..4usize {
            let sz = u32::from_be_bytes(stsz.payload[12 + i * 4..16 + i * 4].try_into().unwrap());
            let off = u32::from_be_bytes(stco.payload[8 + i * 4..12 + i * 4].try_into().unwrap()) as usize;
            assert!(sz > 0, "encoded H.264 sample {i} must be non-empty");
            assert!(off >= mdat.offset + 16 && off + (sz as usize) <= mdat.offset + mdat.total_size);
        }
    }
}

#[test]
fn mp4_hevc_videotoolbox_from_nv12() {
    unsafe {
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 1), S_OK);
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4);
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        com_call_release(bs);

        let w = 128u32;
        let h = 96u32;
        let out_mt = make_video_mt(&MFVideoFormat_HEVC, w, h, 30, 800_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, out_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt);

        let in_mt = make_video_mt(&MFVideoFormat_NV12, w, h, 30, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        for i in 0..3i64 {
            let nv12 = fill_nv12_frame(w as usize, h as usize, (i * 25) as u8);
            let sample = make_sample_1d(&nv12, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw, 6, 0, sample as u64, 0), S_OK);
            com_call_release(sample);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let top = parse_mp4_boxes(&st.data);
        let ftyp = find_box(&top, b"ftyp").unwrap();
        assert!(ftyp.payload.windows(4).any(|w| w == b"hvc1"));
        let moov = find_box(&top, b"moov").unwrap();
        let moov_ch = parse_mp4_boxes(moov.payload);
        let trak = find_box(&moov_ch, b"trak").unwrap();
        let trak_ch = parse_mp4_boxes(trak.payload);
        let mdia = find_box(&trak_ch, b"mdia").unwrap();
        let mdia_ch = parse_mp4_boxes(mdia.payload);
        let minf = find_box(&mdia_ch, b"minf").unwrap();
        let minf_ch = parse_mp4_boxes(minf.payload);
        let stbl = find_box(&minf_ch, b"stbl").unwrap();
        let stbl_ch = parse_mp4_boxes(stbl.payload);
        let stsd = find_box(&stbl_ch, b"stsd").unwrap();
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let hvc1 = find_box(&entries, b"hvc1").expect("missing hvc1");
        let hvc1_sub = parse_mp4_boxes(&hvc1.payload[78..]);
        let hvcc = find_box(&hvc1_sub, b"hvcC").expect("missing hvcC from VideoToolbox HEVC");
        assert!(hvcc.payload.len() >= 23);
        let stsz = find_box(&stbl_ch, b"stsz").unwrap();
        assert_eq!(u32::from_be_bytes(stsz.payload[8..12].try_into().unwrap()), 3);
    }
}

#[test]
fn mp4_h264_plus_aac_audiotoolbox_two_track_and_non_seekable_stream() {
    unsafe {
        // Non-seekable writable IMFByteStream (caps = IS_WRITABLE only; Seek returns E_NOTIMPL!).
        let (bs, bs_state, bs_live) = MockByteStream::new(0x2, &[]);
        let url = wide("av_recording.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let v_out = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 600_000);
        let mut v_idx = 99u32;
        assert_eq!(
            com_call_slot(sw, 3, v_out as u64, (&mut v_idx as *mut u32) as u64, 0),
            S_OK
        );
        assert_eq!(v_idx, 0);
        com_call_release(v_out);

        let a_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        let mut a_idx = 99u32;
        assert_eq!(
            com_call_slot(sw, 3, a_out as u64, (&mut a_idx as *mut u32) as u64, 0),
            S_OK
        );
        assert_eq!(a_idx, 1);
        com_call_release(a_out);

        let v_in = make_video_mt(&MFVideoFormat_RGB32, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw, 4, v_idx as u64, v_in as u64, 0), S_OK);
        com_call_release(v_in);

        let a_in = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, a_idx as u64, a_in as u64, 0), S_OK);
        com_call_release(a_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Submit 3 video frames + 4096 stereo PCM frames (4 AAC packets) in two chunks.
        for i in 0..3i64 {
            let px = fill_bgra_frame(128, 96, (i * 40) as u8);
            let s = make_sample_1d(&px, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw, 6, v_idx as u64, s as u64, 0), S_OK);
            com_call_release(s);
        }
        let pcm_all = fill_pcm16_sine(48_000, 2, 4096);
        let mid = pcm_all.len() / 2;
        let a_s0 = make_sample_1d(&pcm_all[..mid], 0, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, a_s0 as u64, 0), S_OK);
        com_call_release(a_s0);
        // Mid-stream NotifyEndOfSegment must NOT break subsequent AAC encoding!
        assert_eq!(com_call_slot(sw, 9, a_idx as u64, 0, 0), S_OK);
        let a_s1 = make_sample_1d(&pcm_all[mid..], 426_666, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, a_s1 as u64, 0), S_OK);
        com_call_release(a_s1);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);

        let mut all_stats = MfSinkWriterStatistics {
            cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
            ..Default::default()
        };
        assert_eq!(
            com_call_slot(
                sw,
                13,
                MF_SINK_WRITER_ALL_STREAMS as u64,
                (&mut all_stats as *mut MfSinkWriterStatistics) as u64,
                0,
            ),
            S_OK
        );
        assert_eq!(all_stats.qw_num_samples_received, 5); // 3 video + 2 audio buffers
        assert!(all_stats.qw_num_samples_encoded >= 6); // 3 H.264 + >=3 AAC packets
        assert!(all_stats.qw_byte_count_processed > 100);

        com_call_release(sw);
        assert_eq!(bs_live.load(Ordering::Acquire), 0);

        let st = bs_state.lock().unwrap();
        assert!(st.flushed);
        assert_eq!(st.seek_calls, 0, "non-seekable stream must never invoke Seek");
        let top = parse_mp4_boxes(&st.data);
        let moov = find_box(&top, b"moov").unwrap();
        let moov_ch = parse_mp4_boxes(moov.payload);
        let traks: Vec<&Mp4Box<'_>> = moov_ch.iter().filter(|b| &b.fourcc == b"trak").collect();
        assert_eq!(traks.len(), 2, "expected both video and audio tracks in MP4");

        // Verify track 2 is `soun` with `mp4a` + `esds` and non-zero AAC packets.
        let t2_ch = parse_mp4_boxes(traks[1].payload);
        let mdia = find_box(&t2_ch, b"mdia").unwrap();
        let mdia_ch = parse_mp4_boxes(mdia.payload);
        let hdlr = find_box(&mdia_ch, b"hdlr").unwrap();
        assert_eq!(&hdlr.payload[8..12], b"soun");
        let minf = find_box(&mdia_ch, b"minf").unwrap();
        let minf_ch = parse_mp4_boxes(minf.payload);
        let stbl = find_box(&minf_ch, b"stbl").unwrap();
        let stbl_ch = parse_mp4_boxes(stbl.payload);
        let stsd = find_box(&stbl_ch, b"stsd").unwrap();
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let mp4a = find_box(&entries, b"mp4a").expect("missing mp4a");
        let mp4a_sub = parse_mp4_boxes(&mp4a.payload[28..]);
        let esds = find_box(&mp4a_sub, b"esds").expect("missing esds");
        assert!(esds.payload.len() >= 25);
        let stsz = find_box(&stbl_ch, b"stsz").unwrap();
        let aac_pkts = u32::from_be_bytes(stsz.payload[8..12].try_into().unwrap());
        assert!(aac_pkts >= 3, "expected >=3 AAC packets, got {aac_pkts}");
    }
}

#[test]
fn mp4_h264_annex_b_passthrough_extracts_avcc_and_converts_nals() {
    unsafe {
        // Non-zero initial stream prefix (16 bytes) exercises base_pos offset tracking.
        let prefix = [0xAAu8; 16];
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &prefix);
        let url = wide("passthrough.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let mt = make_video_mt(&MFVideoFormat_H264, 640, 360, 30, 1_000_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        // SetInputMediaType with matching subtype -> Passthrough
        assert_eq!(com_call_slot(sw, 4, 0, mt as u64, 0), S_OK);
        com_call_release(mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Sample 0: Annex-B SPS (type 7) + PPS (type 8) + IDR slice (type 5)
        let annex_b_idr: Vec<u8> = [
            &[0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x1E, 0x96, 0x54][..],
            &[0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80][..],
            &[0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0xA0][..],
        ]
        .concat();
        let s0 = make_sample_1d(&annex_b_idr, 0, 333_333, false);
        assert_eq!(com_call_slot(sw, 6, 0, s0 as u64, 0), S_OK);
        com_call_release(s0);

        // Sample 1: Annex-B non-IDR slice (type 1)
        let annex_b_p = [0u8, 0, 0, 1, 0x41, 0x9A, 0x22, 0x11];
        let s1 = make_sample_1d(&annex_b_p, 333_333, 333_333, false);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s1);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        assert_eq!(&st.data[..16], &prefix);
        let mp4 = &st.data[16..];
        let top = parse_mp4_boxes(mp4);
        let mdat = find_box(&top, b"mdat").unwrap();
        // Verify first NAL in mdat starts with 4-byte length prefix = 6 (SPS length).
        assert_eq!(&mdat.payload[0..4], &6u32.to_be_bytes());
        assert_eq!(mdat.payload[4], 0x67);

        let moov = find_box(&top, b"moov").unwrap();
        let moov_ch = parse_mp4_boxes(moov.payload);
        let trak = find_box(&moov_ch, b"trak").unwrap();
        let trak_ch = parse_mp4_boxes(trak.payload);
        let mdia = find_box(&trak_ch, b"mdia").unwrap();
        let mdia_ch = parse_mp4_boxes(mdia.payload);
        let minf = find_box(&mdia_ch, b"minf").unwrap();
        let minf_ch = parse_mp4_boxes(minf.payload);
        let stbl = find_box(&minf_ch, b"stbl").unwrap();
        let stbl_ch = parse_mp4_boxes(stbl.payload);
        let stsd = find_box(&stbl_ch, b"stsd").unwrap();
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let avc1 = find_box(&entries, b"avc1").unwrap();
        let avc1_sub = parse_mp4_boxes(&avc1.payload[78..]);
        let avcc = find_box(&avc1_sub, b"avcC").expect("missing extracted avcC");
        assert_eq!(avcc.payload[1], 0x42); // Baseline profile from SPS
        assert_eq!(avcc.payload[3], 0x1E); // Level 3.0 from SPS
        // Sync sample box should list only sample #1 (the IDR frame).
        let stss = find_box(&stbl_ch, b"stss").expect("missing stss");
        assert_eq!(u32::from_be_bytes(stss.payload[4..8].try_into().unwrap()), 1);
        assert_eq!(u32::from_be_bytes(stss.payload[8..12].try_into().unwrap()), 1);
    }
}

#[test]
fn wave_container_file_url_and_float_pcm_bytestream() {
    unsafe {
        // Part A: real host file write via mounted Windows W:\ path (cleaned up immediately).
        let tmp_dir = std::env::temp_dir();
        crate::path::add_mount("W:\\", &tmp_dir);
        let unique = format!(
            "mfreadwrite_test_{}_{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let host_path = tmp_dir.join(&unique);
        let win_url = format!("W:\\{unique}");
        let win_w = wide(&win_url);

        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(win_w.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sw),
            S_OK
        );

        let pcm_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, pcm_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        // Second stream on WAVE must fail with MF_E_INVALIDREQUEST.
        assert_eq!(
            com_call_slot(sw, 3, pcm_mt as u64, (&mut idx as *mut u32) as u64, 0),
            MF_E_INVALIDREQUEST
        );
        com_call_release(pcm_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let payload = fill_pcm16_sine(48_000, 2, 256);
        let sample = make_sample_1d(&payload, 0, 53_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, sample as u64, 0), S_OK);
        com_call_release(sample);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let wav_bytes = std::fs::read(&host_path).expect("WAVE file should exist on host");
        let _ = std::fs::remove_file(&host_path);
        assert_eq!(&wav_bytes[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav_bytes[4..8].try_into().unwrap()) as usize,
            wav_bytes.len() - 8
        );
        assert_eq!(&wav_bytes[8..12], b"WAVE");
        assert_eq!(&wav_bytes[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav_bytes[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav_bytes[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(wav_bytes[22..24].try_into().unwrap()), 2); // stereo
        assert_eq!(u32::from_le_bytes(wav_bytes[24..28].try_into().unwrap()), 48_000);
        assert_eq!(&wav_bytes[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav_bytes[40..44].try_into().unwrap()) as usize,
            payload.len()
        );
        assert_eq!(&wav_bytes[44..], payload.as_slice());

        // Part B: IEEE 32-bit Float WAVE via MFTranscodeContainerType_WAVE on IMFByteStream.
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 1), S_OK);
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_WAVE);
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        com_call_release(bs);

        let flt_mt = make_audio_mt(&MFAudioFormat_Float, 44_100, 1, 32, 0);
        assert_eq!(
            com_call_slot(sw, 3, flt_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(flt_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let float_payload: Vec<u8> = [0.25f32, -0.5, 0.75, -1.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let fsamp = make_sample_1d(&float_payload, 0, 1000, true);
        assert_eq!(com_call_slot(sw, 6, 0, fsamp as u64, 0), S_OK);
        com_call_release(fsamp);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        assert_eq!(u32::from_le_bytes(st.data[16..20].try_into().unwrap()), 18);
        assert_eq!(u16::from_le_bytes(st.data[20..22].try_into().unwrap()), 3); // IEEE_FLOAT
        assert_eq!(&st.data[38..42], b"data");
        assert_eq!(&st.data[46..], float_payload.as_slice());
    }
}

#[test]
fn avi_container_video_raw_and_pcm_audio() {
    unsafe {
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 1), S_OK);
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_AVI);
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        com_call_release(bs);

        let v_mt = make_video_mt(&MFVideoFormat_RGB32, 16, 16, 30, 0);
        let mut v_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, v_mt as u64, (&mut v_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(v_mt);

        let a_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut a_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_mt as u64, (&mut a_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let frame = fill_bgra_frame(16, 16, 9);
        let vs = make_sample_1d(&frame, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, v_idx as u64, vs as u64, 0), S_OK);
        com_call_release(vs);

        let audio = fill_pcm16_sine(48_000, 2, 128);
        let asamp = make_sample_1d(&audio, 0, 26_666, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, asamp as u64, 0), S_OK);
        com_call_release(asamp);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let avi = &st.data;
        assert_eq!(&avi[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(avi[4..8].try_into().unwrap()) as usize,
            avi.len() - 8
        );
        assert_eq!(&avi[8..12], b"AVI ");
        assert_eq!(&avi[12..16], b"LIST");
        assert_eq!(&avi[20..24], b"hdrl");
        assert!(avi.windows(4).any(|w| w == b"avih"));
        assert!(avi.windows(4).any(|w| w == b"movi"));
        assert!(avi.windows(4).any(|w| w == b"00dc"));
        assert!(avi.windows(4).any(|w| w == b"01wb"));
        // Trailing idx1 must have 2 * 16 = 32 bytes payload.
        let idx1_pos = avi
            .windows(4)
            .rposition(|w| w == b"idx1")
            .expect("missing idx1");
        assert_eq!(
            u32::from_le_bytes(avi[idx1_pos + 4..idx1_pos + 8].try_into().unwrap()),
            32
        );
        assert_eq!(&avi[idx1_pos + 8..idx1_pos + 12], b"00dc");
        assert_eq!(&avi[idx1_pos + 24..idx1_pos + 28], b"01wb");
    }
}

#[test]
fn async_callback_markers_d3d_manager_and_autofinalize() {
    unsafe {
        let (bs, bs_state, bs_live) = MockByteStream::new(0x2 | 0x4, &[]);
        let (cb, cb_log, cb_live) = MockCallback::new();
        let (d3d_mgr, d3d_live) = MockD3dManager::new();

        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 4), S_OK);
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_WAVE);
        set_u32(attrs, &MF_READWRITE_ENABLE_AUTOFINALIZE, 1);
        set_unknown(attrs, &MF_SINK_WRITER_ASYNC_CALLBACK, cb);
        set_unknown(attrs, &MF_SINK_WRITER_D3D_MANAGER, d3d_mgr);

        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        com_call_release(bs);
        com_call_release(cb);
        com_call_release(d3d_mgr);

        // Give the callback a raw pointer so OnMarker can test re-entrant GetStatistics.
        cb_log.lock().unwrap().writer_ptr = sw as usize;

        // Verify GetServiceForStream returns our attached IMFDXGIDeviceManager.
        let mut queried_mgr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot_raw(
                sw,
                12,
                &[
                    MF_SINK_WRITER_MEDIASINK as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    (&IID_IMFDXGIDeviceManager as *const Guid) as u64,
                    (&mut queried_mgr as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT,
            S_OK
        );
        assert!(!queried_mgr.is_null());
        com_call_release(queried_mgr);

        let pcm_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, pcm_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(pcm_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let pcm = fill_pcm16_sine(48_000, 2, 64);
        let s = make_sample_1d(&pcm, 0, 13_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
        com_call_release(s);

        // PlaceMarker must invoke OnMarker(0, 0xCAFE_BABE) and allow re-entrant GetStatistics.
        assert_eq!(com_call_slot(sw, 8, 0, 0xCAFE_BABE, 0), S_OK);
        assert_eq!(com_call_slot(sw, 9, 0, 0, 0), S_OK); // NotifyEndOfSegment
        {
            let log = cb_log.lock().unwrap();
            assert_eq!(log.markers, vec![(0, 0xCAFE_BABE)]);
            assert_eq!(log.reentrant_stats_hr, Some(S_OK));
            assert_eq!(log.finalized_hr, None);
        }

        // Release last ref WITHOUT explicit Finalize(): MF_READWRITE_ENABLE_AUTOFINALIZE must
        // finalize the WAVE headers, flush the stream, fire OnFinalize(S_OK), and release all refs.
        cb_log.lock().unwrap().writer_ptr = 0;
        com_call_release(sw);

        assert_eq!(cb_log.lock().unwrap().finalized_hr, Some(S_OK));
        assert_eq!(bs_live.load(Ordering::Acquire), 0);
        assert_eq!(cb_live.load(Ordering::Acquire), 0);
        assert_eq!(d3d_live.load(Ordering::Acquire), 0);

        let st = bs_state.lock().unwrap();
        assert!(st.flushed);
        assert_eq!(&st.data[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(st.data[40..44].try_into().unwrap()) as usize,
            pcm.len()
        );
    }
}

#[test]
fn mp4_preserves_256_to_511_byte_length_prefixed_nals_verbatim() {
    use super::codecs::PacketFraming;
    use super::muxer::{ContainerKind, ContainerMuxer, OutputTarget, TrackFormat};

    // Build 4-byte length-prefixed AVCC packets whose first NAL lengths are 256 (`00 00 01 00`)
    // and 511 (`00 00 01 FF`) so their leading bytes match a 3-byte Annex-B `00 00 01` prefix.
    let mut pkt_256 = Vec::with_capacity(4 + 256);
    pkt_256.extend_from_slice(&256u32.to_be_bytes());
    pkt_256.push(0x65); // IDR NAL header
    pkt_256.resize(4 + 256, 0xAB);

    let mut pkt_511 = Vec::with_capacity(4 + 511);
    pkt_511.extend_from_slice(&511u32.to_be_bytes());
    pkt_511.push(0x41); // non-IDR slice header
    pkt_511.resize(4 + 511, 0xCD);

    // 1. Direct muxer check with explicit `PacketFraming::LengthPrefixed` (native VideoToolbox path).
    unsafe {
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let target = OutputTarget::from_byte_stream(bs).unwrap();
        let mut muxer = ContainerMuxer::new(ContainerKind::Mp4, target);
        let idx = muxer.add_track(TrackFormat::VideoH264 {
            width: 128,
            height: 96,
            fps_num: 30,
            fps_den: 1,
            avg_bitrate: 500_000,
            avcc: None,
            sps_list: Vec::new(),
            pps_list: Vec::new(),
        });
        muxer.begin().unwrap();
        muxer
            .write_sample(idx, &pkt_256, 0, 333_333, true, PacketFraming::LengthPrefixed)
            .unwrap();
        muxer
            .write_sample(
                idx,
                &pkt_511,
                333_333,
                333_333,
                false,
                PacketFraming::LengthPrefixed,
            )
            .unwrap();
        muxer.finalize().unwrap();
        drop(muxer);

        let st = bs_state.lock().unwrap();
        let top = parse_mp4_boxes(&st.data);
        let mdat = find_box(&top, b"mdat").unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&pkt_256);
        expected.extend_from_slice(&pkt_511);
        assert_eq!(
            mdat.payload,
            expected.as_slice(),
            "LengthPrefixed 256/511-byte AVCC packets must never be mangled as Annex-B"
        );
    }

    // 2. Full COM IMFSinkWriter passthrough (`PacketFraming::Passthrough`) with the exact same
    //    256-byte and 511-byte length-prefixed AVCC packets.
    unsafe {
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("avcc_passthrough.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        let s0 = make_sample_1d(&pkt_256, 0, 333_333, true);
        let s1 = make_sample_1d(&pkt_511, 333_333, 333_333, false);
        assert_eq!(com_call_slot(sw, 6, 0, s0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s0);
        com_call_release(s1);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let top = parse_mp4_boxes(&st.data);
        let mdat = find_box(&top, b"mdat").unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&pkt_256);
        expected.extend_from_slice(&pkt_511);
        assert_eq!(
            mdat.payload,
            expected.as_slice(),
            "Passthrough length-prefixed 256/511-byte AVCC packets must stay intact"
        );
    }
}

#[test]
fn mp4_preserves_timestamp_gaps_track_start_offsets_and_bframe_ctts() {
    unsafe {
        // Part A: Explicit durations + 1-second timestamp gap + track 1 delayed by 500ms.
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("timeline.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let v_mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        let mut v_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, v_mt as u64, (&mut v_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(v_mt);

        let a_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut a_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_mt as u64, (&mut a_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Video: frame 0 at t=0 (dur=33.3ms), frame 1 at t=1.0333s (1-second gap!, dur=33.3ms).
        let nal = [0u8, 0, 0, 4, 0x65, 1, 2, 3];
        let v0 = make_sample_1d(&nal, 0, 333_333, true);
        let v1 = make_sample_1d(&nal, 10_333_333, 333_333, false);
        assert_eq!(com_call_slot(sw, 6, v_idx as u64, v0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw, 6, v_idx as u64, v1 as u64, 0), S_OK);
        com_call_release(v0);
        com_call_release(v1);

        // Audio: starts 500ms after movie origin (pts = 5_000_000, dur = 1_000_000 = 100ms).
        let pcm = vec![0u8; 19200]; // 4800 stereo frames = 100ms
        let a0 = make_sample_1d(&pcm, 5_000_000, 1_000_000, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, a0 as u64, 0), S_OK);
        com_call_release(a0);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let top = parse_mp4_boxes(&st.data);
        let moov = find_box(&top, b"moov").unwrap();
        let moov_ch = parse_mp4_boxes(moov.payload);
        let traks: Vec<&Mp4Box<'_>> = moov_ch.iter().filter(|b| &b.fourcc == b"trak").collect();
        assert_eq!(traks.len(), 2);

        // Track 0 (video): starts at 0 (no edts), stts must encode [93_000, 3_000] (preserving 1s gap).
        let t0_ch = parse_mp4_boxes(traks[0].payload);
        assert!(find_box(&t0_ch, b"edts").is_none());
        let t0_mdia = parse_mp4_boxes(find_box(&t0_ch, b"mdia").unwrap().payload);
        let t0_minf = parse_mp4_boxes(find_box(&t0_mdia, b"minf").unwrap().payload);
        let t0_stbl = parse_mp4_boxes(find_box(&t0_minf, b"stbl").unwrap().payload);
        let t0_stts = find_box(&t0_stbl, b"stts").unwrap();
        assert_eq!(u32::from_be_bytes(t0_stts.payload[4..8].try_into().unwrap()), 2);
        let delta0 = u32::from_be_bytes(t0_stts.payload[12..16].try_into().unwrap());
        let delta1 = u32::from_be_bytes(t0_stts.payload[20..24].try_into().unwrap());
        assert_eq!(delta0, 93_000, "1s timestamp gap must be preserved in stts");
        assert_eq!(delta1, 3_000);

        // Track 1 (audio): starts at 500ms -> must have `edts`/`elst` with 500ms empty dwell edit.
        let t1_ch = parse_mp4_boxes(traks[1].payload);
        let t1_tkhd = find_box(&t1_ch, b"tkhd").unwrap();
        let t1_tkhd_dur = u32::from_be_bytes(t1_tkhd.payload[20..24].try_into().unwrap());
        assert_eq!(t1_tkhd_dur, 600, "tkhd duration = 500ms offset + 100ms media");
        let t1_edts = find_box(&t1_ch, b"edts").expect("delayed track must emit edts");
        let t1_edts_ch = parse_mp4_boxes(t1_edts.payload);
        let elst = find_box(&t1_edts_ch, b"elst").expect("missing elst");
        assert_eq!(elst.payload[0], 1, "elst version 1");
        assert_eq!(u32::from_be_bytes(elst.payload[4..8].try_into().unwrap()), 2);
        let empty_dur = u64::from_be_bytes(elst.payload[8..16].try_into().unwrap());
        let empty_media_time = i64::from_be_bytes(elst.payload[16..24].try_into().unwrap());
        assert_eq!(empty_dur, 500);
        assert_eq!(empty_media_time, -1);
        let play_dur = u64::from_be_bytes(elst.payload[28..36].try_into().unwrap());
        let play_media_time = i64::from_be_bytes(elst.payload[36..44].try_into().unwrap());
        assert_eq!(play_dur, 100);
        assert_eq!(play_media_time, 0);

        // Part B: Out-of-order B-frame PTS emits `ctts` version 1 with exact signed offsets.
        let (bs2, bs2_state, _live2) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);
        let v_mt2 = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        assert_eq!(
            com_call_slot(sw, 3, v_mt2 as u64, (&mut v_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(v_mt2);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        for &(pts, key) in &[
            (0i64, true),
            (666_667i64, false),
            (333_333i64, false),
            (1_000_000i64, false),
        ] {
            let s = make_sample_1d(&nal, pts, 333_333, key);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st2 = bs2_state.lock().unwrap();
        let top2 = parse_mp4_boxes(&st2.data);
        let moov2 = parse_mp4_boxes(find_box(&top2, b"moov").unwrap().payload);
        let trak2 = parse_mp4_boxes(find_box(&moov2, b"trak").unwrap().payload);
        let mdia2 = parse_mp4_boxes(find_box(&trak2, b"mdia").unwrap().payload);
        let minf2 = parse_mp4_boxes(find_box(&mdia2, b"minf").unwrap().payload);
        let stbl2 = parse_mp4_boxes(find_box(&minf2, b"stbl").unwrap().payload);
        let ctts = find_box(&stbl2, b"ctts").expect("out-of-order PTS must emit ctts");
        assert_eq!(ctts.payload[0], 1, "ctts version 1 (signed offsets)");
        let entry_cnt = u32::from_be_bytes(ctts.payload[4..8].try_into().unwrap()) as usize;
        let mut expanded = Vec::new();
        for e in 0..entry_cnt {
            let cnt = u32::from_be_bytes(ctts.payload[8 + e * 8..12 + e * 8].try_into().unwrap());
            let off = i32::from_be_bytes(ctts.payload[12 + e * 8..16 + e * 8].try_into().unwrap());
            for _ in 0..cnt {
                expanded.push(off);
            }
        }
        assert_eq!(expanded, vec![0, 3_000, -3_000, 0]);
    }
}

#[test]
fn avi_videotoolbox_h264_and_hevc_emit_annex_b_with_inline_param_sets() {
    use super::muxer::split_annex_b_nals;

    fn extract_first_00dc_chunk(avi: &[u8]) -> &[u8] {
        let movi_pos = avi
            .windows(4)
            .position(|w| w == b"movi")
            .expect("missing movi");
        let chunk_pos = movi_pos + 4;
        assert_eq!(&avi[chunk_pos..chunk_pos + 4], b"00dc");
        let sz = u32::from_le_bytes(avi[chunk_pos + 4..chunk_pos + 8].try_into().unwrap()) as usize;
        &avi[chunk_pos + 8..chunk_pos + 8 + sz]
    }

    unsafe {
        // 1. AVI + VideoToolbox H.264 from raw RGB32 frames.
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("encoded_h264.avi");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let out_mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 600_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, out_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt);
        let in_mt = make_video_mt(&MFVideoFormat_RGB32, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        for i in 0..2i64 {
            let px = fill_bgra_frame(128, 96, (i * 53) as u8);
            let s = make_sample_1d(&px, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let dc0 = extract_first_00dc_chunk(&st.data);
        assert_eq!(&dc0[0..4], &[0, 0, 0, 1], "AVI H.264 chunk must use Annex-B framing");
        let nals = split_annex_b_nals(dc0);
        assert!(nals.iter().any(|n| !n.is_empty() && (n[0] & 0x1F) == 7), "missing inline SPS");
        assert!(nals.iter().any(|n| !n.is_empty() && (n[0] & 0x1F) == 8), "missing inline PPS");
        assert!(nals.iter().any(|n| !n.is_empty() && (n[0] & 0x1F) == 5), "missing IDR slice");

        // 2. AVI + VideoToolbox HEVC from raw NV12 frames.
        let (bs2, bs2_state, _live2) = MockByteStream::new(0x2 | 0x4, &[]);
        let url2 = wide("encoded_hevc.avi");
        assert_eq!(
            MFCreateSinkWriterFromURL(url2.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);

        let out_mt2 = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 600_000);
        assert_eq!(
            com_call_slot(sw, 3, out_mt2 as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt2);
        let in_mt2 = make_video_mt(&MFVideoFormat_NV12, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_mt2 as u64, 0), S_OK);
        com_call_release(in_mt2);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        for i in 0..2i64 {
            let nv12 = fill_nv12_frame(128, 96, (i * 41) as u8);
            let s = make_sample_1d(&nv12, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st2 = bs2_state.lock().unwrap();
        let hevc_dc0 = extract_first_00dc_chunk(&st2.data);
        assert_eq!(&hevc_dc0[0..4], &[0, 0, 0, 1], "AVI HEVC chunk must use Annex-B framing");
        let hevc_nals = split_annex_b_nals(hevc_dc0);
        assert!(hevc_nals.iter().any(|n| !n.is_empty() && ((n[0] >> 1) & 0x3F) == 32), "missing inline VPS");
        assert!(hevc_nals.iter().any(|n| !n.is_empty() && ((n[0] >> 1) & 0x3F) == 33), "missing inline SPS");
        assert!(hevc_nals.iter().any(|n| !n.is_empty() && ((n[0] >> 1) & 0x3F) == 34), "missing inline PPS");
        assert!(
            hevc_nals
                .iter()
                .any(|n| !n.is_empty() && (16..=21).contains(&((n[0] >> 1) & 0x3F))),
            "missing HEVC IRAP slice"
        );
    }
}

#[test]
fn mp4_aac_audiotoolbox_preserves_timestamp_discontinuity() {
    unsafe {
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("aac_gap.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let a_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        let mut a_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_out as u64, (&mut a_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_out);

        let a_in = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, a_idx as u64, a_in as u64, 0), S_OK);
        com_call_release(a_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Segment 1: 2048 stereo PCM frames (~42.67ms) at t = 0.
        let seg1 = fill_pcm16_sine(48_000, 2, 2048);
        let s1 = make_sample_1d(&seg1, 0, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s1);

        // Segment 2: 2048 stereo PCM frames resuming after a 1-second pause (t = 1.042666s).
        let seg2 = fill_pcm16_sine(48_000, 2, 2048);
        let s2 = make_sample_1d(&seg2, 10_426_666, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, s2 as u64, 0), S_OK);
        com_call_release(s2);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let top = parse_mp4_boxes(&st.data);
        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
        let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
        let mdhd = find_box(&mdia, b"mdhd").unwrap();
        let mdhd_dur = u32::from_be_bytes(mdhd.payload[16..20].try_into().unwrap());
        assert!(
            mdhd_dur >= 48_000,
            "AAC track mdhd duration ({mdhd_dur} ticks @ 48kHz) must include the 1s discontinuity"
        );
        let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
        let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
        let stts = find_box(&stbl, b"stts").unwrap();
        let entry_cnt = u32::from_be_bytes(stts.payload[4..8].try_into().unwrap()) as usize;
        let max_delta = (0..entry_cnt)
            .map(|i| u32::from_be_bytes(stts.payload[12 + i * 8..16 + i * 8].try_into().unwrap()))
            .max()
            .unwrap_or(0);
        assert!(
            max_delta >= 35_000,
            "stts max delta ({max_delta}) must reflect the 1-second audio pause"
        );
    }
}

#[test]
fn avi_raw_rgb32_restores_bottom_up_row_order_from_2d_and_1d_buffers() {
    use super::MF_MT_DEFAULT_STRIDE;
    use crate::types::FALSE;

    const TOP_PIXEL: [u8; 4] = [0x00, 0x00, 0xFF, 0xFF]; // Red (BGRA)
    const BOT_PIXEL: [u8; 4] = [0xFF, 0x00, 0x00, 0xFF]; // Blue (BGRA)
    let top_row: Vec<u8> = [TOP_PIXEL, TOP_PIXEL].concat();
    let bot_row: Vec<u8> = [BOT_PIXEL, BOT_PIXEL].concat();
    // Positive biHeight BI_RGB expects bottom row first, top row second.
    let expected_bottom_up: Vec<u8> = [bot_row.as_slice(), top_row.as_slice()].concat();

    fn extract_all_00dc_chunks(avi: &[u8]) -> Vec<&[u8]> {
        let movi_pos = avi.windows(4).position(|w| w == b"movi").unwrap();
        let movi_size =
            u32::from_le_bytes(avi[movi_pos - 4..movi_pos].try_into().unwrap()) as usize;
        let end = (movi_pos + movi_size).min(avi.len());
        let mut pos = movi_pos + 4;
        let mut out = Vec::new();
        while pos + 8 <= end {
            let tag = &avi[pos..pos + 4];
            let sz = u32::from_le_bytes(avi[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if tag == b"00dc" {
                out.push(&avi[pos + 8..pos + 8 + sz]);
            }
            pos += 8 + sz + (sz & 1);
        }
        out
    }

    unsafe {
        let make_2d_sample = |bottom_up: i32, pts: i64| -> *mut c_void {
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreate2DMediaBuffer(2, 2, 21, bottom_up, &mut buf), S_OK);
            let mut buf2d: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(buf, &crate::misc::mfplat::IID_IMF2DBuffer, &mut buf2d),
                S_OK
            );
            let mut scan0: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            assert_eq!(
                com_call_slot(
                    buf2d,
                    3,
                    (&mut scan0 as *mut *mut u8) as u64,
                    (&mut pitch as *mut i32) as u64,
                    0,
                ),
                S_OK
            );
            // Lock2D always points scan0 at logical top row (row 0) and scan0 + pitch at row 1.
            std::ptr::copy_nonoverlapping(top_row.as_ptr(), scan0, 8);
            std::ptr::copy_nonoverlapping(bot_row.as_ptr(), scan0.offset(pitch as isize), 8);
            assert_eq!(com_call_slot(buf2d, 4, 0, 0, 0), S_OK);
            com_call_release(buf2d);
            assert_eq!(com_call_slot(sample, 42, buf as u64, 0, 0), S_OK);
            com_call_release(buf);
            assert_eq!(com_call_slot(sample, 36, pts as u64, 0, 0), S_OK);
            sample
        };

        // Writer 1: default top-down 1D + bottom-up 2D + top-down 2D.
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("raw_rgb_order.avi");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let v_mt = make_video_mt(&MFVideoFormat_RGB32, 2, 2, 30, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, v_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(v_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Frame 0: bottom-up IMF2DBuffer (negative pitch -8)
        let f0 = make_2d_sample(TRUE, 0);
        assert_eq!(com_call_slot(sw, 6, 0, f0 as u64, 0), S_OK);
        com_call_release(f0);
        // Frame 1: top-down IMF2DBuffer (positive pitch +8)
        let f1 = make_2d_sample(FALSE, 333_333);
        assert_eq!(com_call_slot(sw, 6, 0, f1 as u64, 0), S_OK);
        com_call_release(f1);
        // Frame 2: top-down 1D buffer (top row first in memory)
        let top_down_1d: Vec<u8> = [top_row.as_slice(), bot_row.as_slice()].concat();
        let f2 = make_sample_1d(&top_down_1d, 666_666, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, f2 as u64, 0), S_OK);
        com_call_release(f2);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let strf_pos = st.data.windows(4).position(|w| w == b"strf").unwrap();
        let bi_height =
            i32::from_le_bytes(st.data[strf_pos + 16..strf_pos + 20].try_into().unwrap());
        assert_eq!(bi_height, 2, "AVI BI_RGB declares positive biHeight (bottom-up)");
        let chunks = extract_all_00dc_chunks(&st.data);
        assert_eq!(chunks.len(), 3);
        for (i, ch) in chunks.iter().enumerate() {
            assert_eq!(
                *ch,
                expected_bottom_up.as_slice(),
                "AVI RGB32 frame {i} must be bottom-up to match positive biHeight"
            );
        }

        // Writer 2: bottom-up 1D buffer with explicit negative MF_MT_DEFAULT_STRIDE (-8).
        let (bs2, bs2_state, _live2) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);
        let v_mt2 = make_video_mt(&MFVideoFormat_RGB32, 2, 2, 30, 0);
        set_u32(v_mt2, &MF_MT_DEFAULT_STRIDE, (-8i32) as u32);
        assert_eq!(
            com_call_slot(sw, 3, v_mt2 as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(v_mt2);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let f_bu1d = make_sample_1d(&expected_bottom_up, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, f_bu1d as u64, 0), S_OK);
        com_call_release(f_bu1d);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st2 = bs2_state.lock().unwrap();
        let chunks2 = extract_all_00dc_chunks(&st2.data);
        assert_eq!(chunks2.len(), 1);
        assert_eq!(chunks2[0], expected_bottom_up.as_slice());
    }
}

#[test]
fn avi_aac_serializes_audio_specific_config_in_strf() {
    unsafe {
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("aac_in_avi.avi");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let a_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_out as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_out);

        let a_in = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, 0, a_in as u64, 0), S_OK);
        com_call_release(a_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let pcm = fill_pcm16_sine(48_000, 2, 2048);
        let s = make_sample_1d(&pcm, 0, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
        com_call_release(s);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let st = bs_state.lock().unwrap();
        let avi = &st.data;
        assert_eq!(
            u32::from_le_bytes(avi[4..8].try_into().unwrap()) as usize,
            avi.len() - 8
        );
        let strf_pos = avi.windows(4).position(|w| w == b"strf").expect("missing strf");
        let chunk_sz = u32::from_le_bytes(avi[strf_pos + 4..strf_pos + 8].try_into().unwrap());
        let fmt_tag = u16::from_le_bytes(avi[strf_pos + 8..strf_pos + 10].try_into().unwrap());
        let cb_size = u16::from_le_bytes(avi[strf_pos + 24..strf_pos + 26].try_into().unwrap());
        assert_eq!(fmt_tag, 0x00FF, "WAVE_FORMAT_RAW_AAC1");
        assert!(cb_size >= 2, "AAC strf must serialize AudioSpecificConfig");
        assert_eq!(chunk_sz, 18 + (cb_size as u32));
        // 48kHz stereo AAC-LC AudioSpecificConfig starts with 0x11, 0x90.
        assert_eq!(&avi[strf_pos + 26..strf_pos + 28], &[0x11, 0x90]);
        assert!(avi.windows(4).any(|w| w == b"00wb"));
    }
}

#[test]
fn pcm_default_target_bit_depth_rejects_mismatched_input() {
    use crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;

    unsafe {
        let (bs, _st, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("pcm_bits_check.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        // Omit MF_MT_AUDIO_BITS_PER_SAMPLE on target -> defaults to 16-bit PCM.
        let target_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 0, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, target_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(target_mt);

        // 24-bit and 32-bit PCM inputs must be rejected against the effective 16-bit target.
        let in_24 = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 24, 0);
        assert_eq!(
            com_call_slot(sw, 4, 0, in_24 as u64, 0),
            MF_E_INVALIDMEDIATYPE
        );
        com_call_release(in_24);

        let in_32 = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 32, 0);
        assert_eq!(
            com_call_slot(sw, 4, 0, in_32 as u64, 0),
            MF_E_INVALIDMEDIATYPE
        );
        com_call_release(in_32);

        // Matching 16-bit PCM input succeeds.
        let in_16 = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_16 as u64, 0), S_OK);
        com_call_release(in_16);
        com_call_release(sw);
    }
}

#[test]
fn avi_raw_yuv_strips_padded_default_stride_for_yuy2_nv12_and_i420() {
    use super::{MFVideoFormat_I420, MFVideoFormat_YUY2, MF_MT_DEFAULT_STRIDE};

    fn first_00dc(avi: &[u8]) -> &[u8] {
        let movi = avi.windows(4).position(|w| w == b"movi").unwrap();
        assert_eq!(&avi[movi + 4..movi + 8], b"00dc");
        let sz = u32::from_le_bytes(avi[movi + 8..movi + 12].try_into().unwrap()) as usize;
        &avi[movi + 12..movi + 12 + sz]
    }

    unsafe {
        let url = wide("raw_yuv.avi");

        // 1. YUY2 4x2 (row_bytes=8) supplied with padded MF_MT_DEFAULT_STRIDE = 16.
        let (bs1, st1, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs1, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs1);
        let yuy2_mt = make_video_mt(&MFVideoFormat_YUY2, 4, 2, 30, 0);
        set_u32(yuy2_mt, &MF_MT_DEFAULT_STRIDE, 16);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, yuy2_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(yuy2_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let mut yuy2_padded = vec![0xEEu8; 32];
        yuy2_padded[0..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        yuy2_padded[16..24].copy_from_slice(&[11, 12, 13, 14, 15, 16, 17, 18]);
        let s1 = make_sample_1d(&yuy2_padded, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s1);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);
        assert_eq!(
            first_00dc(&st1.lock().unwrap().data),
            &[1, 2, 3, 4, 5, 6, 7, 8, 11, 12, 13, 14, 15, 16, 17, 18]
        );

        // 2. NV12 4x2 (tight = 4*2 Y + 4*1 UV = 12B) with padded MF_MT_DEFAULT_STRIDE = 8.
        let (bs2, st2, _) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);
        let nv12_mt = make_video_mt(&MFVideoFormat_NV12, 4, 2, 30, 0);
        set_u32(nv12_mt, &MF_MT_DEFAULT_STRIDE, 8);
        assert_eq!(
            com_call_slot(sw, 3, nv12_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(nv12_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let mut nv12_padded = vec![0xEEu8; 8 * 2 + 8];
        nv12_padded[0..4].copy_from_slice(&[10, 11, 12, 13]);
        nv12_padded[8..12].copy_from_slice(&[20, 21, 22, 23]);
        nv12_padded[16..20].copy_from_slice(&[30, 31, 32, 33]);
        let s2 = make_sample_1d(&nv12_padded, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, s2 as u64, 0), S_OK);
        com_call_release(s2);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);
        assert_eq!(
            first_00dc(&st2.lock().unwrap().data),
            &[10, 11, 12, 13, 20, 21, 22, 23, 30, 31, 32, 33]
        );

        // 3. I420 4x2 (tight = 8B Y + 2B U + 2B V = 12B) with padded MF_MT_DEFAULT_STRIDE = 8 (uv_stride=4).
        let (bs3, st3, _) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs3, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs3);
        let i420_mt = make_video_mt(&MFVideoFormat_I420, 4, 2, 30, 0);
        set_u32(i420_mt, &MF_MT_DEFAULT_STRIDE, 8);
        assert_eq!(
            com_call_slot(sw, 3, i420_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(i420_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let mut i420_padded = vec![0xEEu8; 8 * 2 + 4 + 4];
        i420_padded[0..4].copy_from_slice(&[1, 2, 3, 4]);
        i420_padded[8..12].copy_from_slice(&[5, 6, 7, 8]);
        i420_padded[16..18].copy_from_slice(&[90, 91]); // U plane
        i420_padded[20..22].copy_from_slice(&[92, 93]); // V plane
        let s3 = make_sample_1d(&i420_padded, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, s3 as u64, 0), S_OK);
        com_call_release(s3);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);
        assert_eq!(
            first_00dc(&st3.lock().unwrap().data),
            &[1, 2, 3, 4, 5, 6, 7, 8, 90, 91, 92, 93]
        );
    }
}

#[test]
fn mp4_float_pcm_and_high_sample_rate_use_v2_lpcm_and_mp4a() {
    unsafe {
        let url = wide("hi_res_audio.mp4");

        // 1. 32-bit little-endian IEEE Float PCM @ 48 kHz -> Sound Sample Description v2 `lpcm`
        //    with explicit little-endian float flags (IsFloat | IsPacked, IsBigEndian = 0).
        let (bs1, st1, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs1, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs1);
        let flt_mt = make_audio_mt(&MFAudioFormat_Float, 48_000, 2, 32, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, flt_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(flt_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let flt_bytes: Vec<u8> = [0.5f32, -0.5f32]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let s1 = make_sample_1d(&flt_bytes, 0, 208, true);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s1);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        {
            let guard = st1.lock().unwrap();
            let top = parse_mp4_boxes(&guard.data);
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsd = find_box(&stbl, b"stsd").unwrap();
            let entries = parse_mp4_boxes(&stsd.payload[8..]);
            let lpcm = find_box(&entries, b"lpcm").expect("float PCM must use v2 lpcm");
            assert_eq!(lpcm.payload.len(), 64);
            assert_eq!(u16::from_be_bytes(lpcm.payload[8..10].try_into().unwrap()), 2); // version=2
            assert_eq!(u32::from_be_bytes(lpcm.payload[28..32].try_into().unwrap()), 72); // sizeOfStructOnly
            let sr = f64::from_be_bytes(lpcm.payload[32..40].try_into().unwrap());
            assert_eq!(sr, 48_000.0);
            assert_eq!(u32::from_be_bytes(lpcm.payload[40..44].try_into().unwrap()), 2); // channels
            assert_eq!(u32::from_be_bytes(lpcm.payload[48..52].try_into().unwrap()), 32); // bits
            assert_eq!(u32::from_be_bytes(lpcm.payload[52..56].try_into().unwrap()), 0x09); // float|packed, LE
            assert_eq!(u32::from_be_bytes(lpcm.payload[56..60].try_into().unwrap()), 8); // block_align
            assert_eq!(u32::from_be_bytes(lpcm.payload[60..64].try_into().unwrap()), 1); // frames/pkt
        }

        // 2. 16-bit PCM @ 96 kHz (> 65535 Hz) -> Sound Sample Description v2 `lpcm` preserving 96000.0 Hz.
        let (bs2, st2, _) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);
        let hi_pcm = make_audio_mt(&MFAudioFormat_PCM, 96_000, 2, 16, 0);
        assert_eq!(
            com_call_slot(sw, 3, hi_pcm as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(hi_pcm);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let pcm96 = fill_pcm16_sine(96_000, 2, 128);
        let s2 = make_sample_1d(&pcm96, 0, 13_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, s2 as u64, 0), S_OK);
        com_call_release(s2);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        {
            let guard = st2.lock().unwrap();
            let top = parse_mp4_boxes(&guard.data);
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsd = find_box(&stbl, b"stsd").unwrap();
            let entries = parse_mp4_boxes(&stsd.payload[8..]);
            let lpcm = find_box(&entries, b"lpcm").expect("96kHz PCM must use v2 lpcm");
            let sr = f64::from_be_bytes(lpcm.payload[32..40].try_into().unwrap());
            assert_eq!(sr, 96_000.0, "96kHz sample rate must not be clamped to 65535");
            assert_eq!(u32::from_be_bytes(lpcm.payload[52..56].try_into().unwrap()), 0x0C); // signed|packed, LE
        }

        // 3. AAC @ 96 kHz (> 65535 Hz) -> Sound Sample Description v2 `mp4a` + `esds`.
        let (bs3, st3, _) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs3, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs3);
        let hi_aac = make_audio_mt(&MFAudioFormat_AAC, 96_000, 2, 16, 256_000);
        assert_eq!(
            com_call_slot(sw, 3, hi_aac as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(hi_aac);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let dummy_aac = make_sample_1d(&[0x21, 0x10, 0x04, 0x60], 0, 106_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, dummy_aac as u64, 0), S_OK);
        com_call_release(dummy_aac);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        {
            let guard = st3.lock().unwrap();
            let top = parse_mp4_boxes(&guard.data);
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsd = find_box(&stbl, b"stsd").unwrap();
            let entries = parse_mp4_boxes(&stsd.payload[8..]);
            let mp4a = find_box(&entries, b"mp4a").expect("missing mp4a");
            assert_eq!(u16::from_be_bytes(mp4a.payload[8..10].try_into().unwrap()), 2);
            let sr = f64::from_be_bytes(mp4a.payload[32..40].try_into().unwrap());
            assert_eq!(sr, 96_000.0);
            let mp4a_sub = parse_mp4_boxes(&mp4a.payload[64..]);
            assert!(find_box(&mp4a_sub, b"esds").is_some());
        }
    }
}

#[test]
fn flush_discards_pending_aac_pcm_and_resets_encoder() {
    unsafe {
        // Part A: Queue < 1024 PCM frames (512 frames -> 0 packets emitted), call Flush(0),
        // then Finalize() -> 0 AAC packets must be written (pending PCM was discarded).
        let (bs1, st1, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("flush_discard.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs1, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs1);

        let a_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_out as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_out);
        let a_in = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, 0, a_in as u64, 0), S_OK);
        com_call_release(a_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let short_pcm = fill_pcm16_sine(48_000, 2, 512);
        let s0 = make_sample_1d(&short_pcm, 0, 106_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, s0 as u64, 0), S_OK);
        com_call_release(s0);

        // IMFSinkWriter::Flush (slot 10) must drop those 512 queued PCM frames!
        assert_eq!(com_call_slot(sw, 10, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);

        let mut stats = MfSinkWriterStatistics {
            cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
            ..Default::default()
        };
        assert_eq!(
            com_call_slot(sw, 13, 0, (&mut stats as *mut MfSinkWriterStatistics) as u64, 0),
            S_OK
        );
        assert_eq!(stats.qw_num_samples_received, 1);
        assert_eq!(
            stats.qw_num_samples_encoded, 0,
            "Flush must discard queued <1024-frame PCM instead of draining it on Finalize"
        );
        com_call_release(sw);

        {
            let guard = st1.lock().unwrap();
            let top = parse_mp4_boxes(&guard.data);
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsz = find_box(&stbl, b"stsz").unwrap();
            assert_eq!(u32::from_be_bytes(stsz.payload[8..12].try_into().unwrap()), 0);
        }

        // Part B: After Flush discards pending PCM, subsequent fresh samples at a new timestamp
        // encode cleanly starting at the post-flush PTS.
        let (bs2, st2, _) = MockByteStream::new(0x2 | 0x4, &[]);
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs2, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs2);
        let a_out2 = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        assert_eq!(
            com_call_slot(sw, 3, a_out2 as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_out2);
        let a_in2 = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, 0, a_in2 as u64, 0), S_OK);
        com_call_release(a_in2);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        let canceled = make_sample_1d(&short_pcm, 0, 106_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, canceled as u64, 0), S_OK);
        com_call_release(canceled);
        assert_eq!(
            com_call_slot(sw, 10, MF_SINK_WRITER_ALL_STREAMS as u64, 0, 0),
            S_OK
        );

        let fresh_pcm = fill_pcm16_sine(48_000, 2, 2048);
        let fresh = make_sample_1d(&fresh_pcm, 5_000_000, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, fresh as u64, 0), S_OK);
        com_call_release(fresh);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        {
            let guard = st2.lock().unwrap();
            let top = parse_mp4_boxes(&guard.data);
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            // Post-flush segment started at 500ms -> edts must carry a 500ms empty dwell edit.
            let edts = parse_mp4_boxes(find_box(&trak, b"edts").expect("missing edts").payload);
            let elst = find_box(&edts, b"elst").unwrap();
            assert_eq!(u64::from_be_bytes(elst.payload[8..16].try_into().unwrap()), 500);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsz = find_box(&stbl, b"stsz").unwrap();
            assert!(u32::from_be_bytes(stsz.payload[8..12].try_into().unwrap()) >= 2);
        }
    }
}

#[test]
fn aac_reads_mf_mt_audio_avg_bytes_per_second_bitrate() {
    use super::MF_MT_AUDIO_AVG_BYTES_PER_SECOND;

    unsafe {
        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("aac_avg_bps.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        // Configure AAC using MF_MT_AUDIO_AVG_BYTES_PER_SECOND (24,000 B/s = 192,000 bps)
        // WITHOUT setting MF_MT_AVG_BITRATE.
        let a_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 0);
        set_u32(a_out, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_out as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_out);

        let a_in = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, 0, a_in as u64, 0), S_OK);
        com_call_release(a_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        let pcm = fill_pcm16_sine(48_000, 2, 2048);
        let s = make_sample_1d(&pcm, 0, 426_666, true);
        assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
        com_call_release(s);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let guard = st.lock().unwrap();
        let top = parse_mp4_boxes(&guard.data);
        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
        let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
        let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
        let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
        let stsd = find_box(&stbl, b"stsd").unwrap();
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let mp4a = find_box(&entries, b"mp4a").unwrap();
        let mp4a_sub = parse_mp4_boxes(&mp4a.payload[28..]);
        let esds = find_box(&mp4a_sub, b"esds").unwrap();
        // DecoderConfigDescriptor starts after version/flags(4) + ES_Descr hdr(5) = offset 9;
        // inside DecoderConfigDescriptor: tag(1)+len(1)+oti(1)+streamType(1)+bufSize(3) = 7 -> maxBitrate at +16, avgBitrate at +20.
        let avg_bps = u32::from_be_bytes(esds.payload[20..24].try_into().unwrap());
        assert_eq!(
            avg_bps, 192_000,
            "MF_MT_AUDIO_AVG_BYTES_PER_SECOND (24000 B/s) must configure 192000 bps"
        );
    }
}

#[test]
fn avi_preserves_video_gaps_audio_silence_and_stream_start_offsets() {
    unsafe {
        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("avi_timeline.avi");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let v_mt = make_video_mt(&MFVideoFormat_RGB32, 4, 4, 30, 0);
        let mut v_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, v_mt as u64, (&mut v_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(v_mt);

        let a_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut a_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_mt as u64, (&mut a_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Video: frame 0 at t=0, frame 1 after a 1-second gap at t=1.0333s (30 drop frames).
        let frame = fill_bgra_frame(4, 4, 5);
        let vf0 = make_sample_1d(&frame, 0, 333_333, true);
        let vf1 = make_sample_1d(&frame, 10_333_333, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, v_idx as u64, vf0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw, 6, v_idx as u64, vf1 as u64, 0), S_OK);
        com_call_release(vf0);
        com_call_release(vf1);

        // Audio PCM: starts 500ms late (dwStart = 24,000 samples @ 48kHz), 100ms chunk at t=500ms,
        // then another 100ms chunk after a 400ms gap at t=1.000s (total audio length = 28,800 samples).
        let pcm_100ms = fill_pcm16_sine(48_000, 2, 4800);
        let af0 = make_sample_1d(&pcm_100ms, 5_000_000, 1_000_000, true);
        let af1 = make_sample_1d(&pcm_100ms, 10_000_000, 1_000_000, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, af0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, af1 as u64, 0), S_OK);
        com_call_release(af0);
        com_call_release(af1);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let guard = st.lock().unwrap();
        let avi = &guard.data;
        let avih_pos = avi.windows(4).position(|w| w == b"avih").unwrap();
        let avih_total_frames =
            u32::from_le_bytes(avi[avih_pos + 24..avih_pos + 28].try_into().unwrap());
        assert_eq!(avih_total_frames, 32, "2 real frames + 30 drop frames = 32");

        // Locate both `strh` headers inside `hdrl`.
        let strh_positions: Vec<usize> = avi
            .windows(4)
            .enumerate()
            .filter_map(|(i, w)| (w == b"strh").then_some(i))
            .collect();
        assert_eq!(strh_positions.len(), 2);

        // Video strh: dwStart = 0, dwLength = 32
        let v_strh = strh_positions[0];
        let v_dw_start = u32::from_le_bytes(avi[v_strh + 36..v_strh + 40].try_into().unwrap());
        let v_dw_len = u32::from_le_bytes(avi[v_strh + 40..v_strh + 44].try_into().unwrap());
        assert_eq!(v_dw_start, 0);
        assert_eq!(v_dw_len, 32);

        // Audio PCM strh: dwStart = 24_000 (500ms @ 48kHz), dwLength = 28_800 (600ms incl. 400ms silence pad)
        let a_strh = strh_positions[1];
        let a_dw_start = u32::from_le_bytes(avi[a_strh + 36..a_strh + 40].try_into().unwrap());
        let a_dw_len = u32::from_le_bytes(avi[a_strh + 40..a_strh + 44].try_into().unwrap());
        assert_eq!(a_dw_start, 24_000);
        assert_eq!(a_dw_len, 28_800);
    }
}

#[test]
fn mp4_aac_priming_and_trailing_padding_encoded_in_elst() {
    unsafe {
        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("aac_priming.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let a_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, a_out as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(a_out);

        let a_in = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, 0, a_in as u64, 0), S_OK);
        com_call_release(a_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        // 4096 PCM frames @ 48 kHz = 85.33 ms of valid audio.
        let pcm = fill_pcm16_sine(48_000, 2, 4096);
        let s = make_sample_1d(&pcm, 0, 853_333, true);
        assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
        com_call_release(s);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let guard = st.lock().unwrap();
        let top = parse_mp4_boxes(&guard.data);
        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
        let tkhd = find_box(&trak, b"tkhd").unwrap();
        let tkhd_dur_ms = u32::from_be_bytes(tkhd.payload[20..24].try_into().unwrap());
        assert_eq!(
            tkhd_dur_ms, 85,
            "tkhd duration must reflect trimmed valid audio (85ms), not inflated coded duration"
        );
        let edts = parse_mp4_boxes(find_box(&trak, b"edts").expect("missing priming edts").payload);
        let elst = find_box(&edts, b"elst").expect("missing elst");
        assert_eq!(elst.payload[0], 1);
        assert_eq!(u32::from_be_bytes(elst.payload[4..8].try_into().unwrap()), 1);
        let seg_dur = u64::from_be_bytes(elst.payload[8..16].try_into().unwrap());
        let media_time = i64::from_be_bytes(elst.payload[16..24].try_into().unwrap());
        assert_eq!(seg_dur, 85);
        assert!(
            media_time >= 1024,
            "elst media_time ({media_time}) must skip Apple AAC-LC leading priming samples (typically 2112)"
        );
    }
}

#[test]
fn aac_rejects_non_raw_payload_type_in_add_stream_and_passthrough() {
    use super::MF_MT_AAC_PAYLOAD_TYPE;
    use crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;

    unsafe {
        let (bs, _st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("aac_payload_check.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        // ADTS target (payload_type = 1) must be rejected for MP4 `mp4a`.
        let adts_mt = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        set_u32(adts_mt, &MF_MT_AAC_PAYLOAD_TYPE, 1);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, adts_mt as u64, (&mut idx as *mut u32) as u64, 0),
            MF_E_INVALIDMEDIATYPE
        );

        // Raw AAC target (payload_type omitted -> 0) succeeds.
        let raw_mt = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        assert_eq!(
            com_call_slot(sw, 3, raw_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        // ADTS input (payload_type = 1) must be rejected before selecting passthrough!
        assert_eq!(
            com_call_slot(sw, 4, 0, adts_mt as u64, 0),
            MF_E_INVALIDMEDIATYPE
        );
        // Raw AAC input (payload_type = 0) succeeds.
        set_u32(raw_mt, &MF_MT_AAC_PAYLOAD_TYPE, 0);
        assert_eq!(com_call_slot(sw, 4, 0, raw_mt as u64, 0), S_OK);

        com_call_release(adts_mt);
        com_call_release(raw_mt);
        com_call_release(sw);
    }
}

#[test]
fn video_flush_forces_keyframe_on_next_encoded_frame() {
    unsafe {
        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("video_flush_idr.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let out_mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 800_000);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, out_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt);
        let in_mt = make_video_mt(&MFVideoFormat_RGB32, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        // Encode two pre-flush frames, then drain segment and submit a 3rd frame to discard on Flush.
        for i in 0..2i64 {
            let px = fill_bgra_frame(128, 96, (i * 19) as u8);
            let s = make_sample_1d(&px, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 9, 0, 0, 0), S_OK); // NotifyEndOfSegment -> drains frames 0..1

        let mut pre_stats = MfSinkWriterStatistics {
            cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
            ..Default::default()
        };
        assert_eq!(
            com_call_slot(
                sw,
                13,
                0,
                (&mut pre_stats as *mut MfSinkWriterStatistics) as u64,
                0,
            ),
            S_OK
        );
        let pre_count = pre_stats.qw_num_samples_encoded as u32;
        assert_eq!(pre_count, 2);

        // Flush resets prediction chain so the next encoded frame MUST be an IDR keyframe!
        assert_eq!(com_call_slot(sw, 10, 0, 0, 0), S_OK);
        for i in 2..4i64 {
            let px = fill_bgra_frame(128, 96, (i * 23) as u8);
            let s = make_sample_1d(&px, i * 333_333, 333_333, false);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let guard = st.lock().unwrap();
        let top = parse_mp4_boxes(&guard.data);
        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
        let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
        let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
        let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
        let stsz = find_box(&stbl, b"stsz").unwrap();
        assert_eq!(u32::from_be_bytes(stsz.payload[8..12].try_into().unwrap()), 4);
        // If stss is present (i.e. not all frames are keyframes), sample #(pre_count + 1) = #3
        // MUST be listed as a sync/keyframe! (If stss is omitted, all 4 frames are sync frames.)
        if let Some(stss) = find_box(&stbl, b"stss") {
            let cnt = u32::from_be_bytes(stss.payload[4..8].try_into().unwrap()) as usize;
            let sync_samples: Vec<u32> = (0..cnt)
                .map(|i| {
                    u32::from_be_bytes(stss.payload[8 + i * 4..12 + i * 4].try_into().unwrap())
                })
                .collect();
            assert!(
                sync_samples.contains(&(pre_count + 1)),
                "first post-Flush video frame (#{}) must be a forced keyframe; sync_samples={sync_samples:?}",
                pre_count + 1
            );
        }
    }
}

#[test]
fn mp4_length_prefixed_passthrough_extracts_avcc_and_hvcc() {
    fn pack_lp(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            out.extend_from_slice(nal);
        }
        out
    }

    fn pack_annex_b(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    }

    unsafe {
        // 1. H.264: identical SPS/PPS/IDR in length-prefixed vs Annex-B passthrough (no seq header)
        // must produce the exact same `avcC` box, preserve length-prefixed framing verbatim, and
        // detect the IDR keyframe in `stss`.
        let sps: [u8; 7] = [0x67, 0x42, 0xE0, 0x1E, 0xDA, 0x05, 0x82];
        let pps: [u8; 4] = [0x68, 0xCE, 0x38, 0x80];
        let mut idr_256 = vec![0x65u8; 256]; // 256-byte IDR (`00 00 01 00` length prefix)
        idr_256[1] = 0x88;
        let non_idr: [u8; 6] = [0x41, 0x9A, 0x11, 0x22, 0x33, 0x44];

        let lp_sample0 = pack_lp(&[&sps, &pps, &idr_256]);
        let lp_sample1 = pack_lp(&[&non_idr]);
        let ab_sample0 = pack_annex_b(&[&sps, &pps, &idr_256]);
        let ab_sample1 = pack_annex_b(&[&non_idr]);

        let write_h264 = |s0: &[u8], s1: &[u8]| -> Vec<u8> {
            let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
            let url = wide("h264_cfg.mp4");
            let mut sw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
                S_OK
            );
            com_call_release(bs);
            let mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
            let mut idx = 0u32;
            assert_eq!(
                com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
                S_OK
            );
            com_call_release(mt);
            assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
            // Leave CleanPoint=false to confirm IDR detection also works on length-prefixed NALs.
            let sample0 = make_sample_1d(s0, 0, 333_333, false);
            let sample1 = make_sample_1d(s1, 333_333, 333_333, false);
            assert_eq!(com_call_slot(sw, 6, 0, sample0 as u64, 0), S_OK);
            assert_eq!(com_call_slot(sw, 6, 0, sample1 as u64, 0), S_OK);
            com_call_release(sample0);
            com_call_release(sample1);
            assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
            com_call_release(sw);
            let data = st.lock().unwrap().data.clone();
            data
        };

        let lp_mp4 = write_h264(&lp_sample0, &lp_sample1);
        let ab_mp4 = write_h264(&ab_sample0, &ab_sample1);

        let extract_avcc_and_stss = |mp4: &[u8]| -> (Vec<u8>, Vec<u8>, Vec<u32>) {
            let top = parse_mp4_boxes(mp4);
            let mdat = find_box(&top, b"mdat").unwrap().payload.to_vec();
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsd = find_box(&stbl, b"stsd").unwrap();
            let entries = parse_mp4_boxes(&stsd.payload[8..]);
            let avc1 = find_box(&entries, b"avc1").expect("missing avc1");
            let avc1_sub = parse_mp4_boxes(&avc1.payload[78..]);
            let avcc = find_box(&avc1_sub, b"avcC")
                .expect("missing avcC")
                .payload
                .to_vec();
            let stss = find_box(&stbl, b"stss").expect("missing stss");
            let cnt = u32::from_be_bytes(stss.payload[4..8].try_into().unwrap()) as usize;
            let syncs: Vec<u32> = (0..cnt)
                .map(|i| {
                    u32::from_be_bytes(stss.payload[8 + i * 4..12 + i * 4].try_into().unwrap())
                })
                .collect();
            (mdat, avcc, syncs)
        };

        let (lp_mdat, lp_avcc, lp_syncs) = extract_avcc_and_stss(&lp_mp4);
        let (ab_mdat, ab_avcc, ab_syncs) = extract_avcc_and_stss(&ab_mp4);
        assert_eq!(lp_avcc, ab_avcc, "length-prefixed and Annex-B must emit identical avcC");
        assert_eq!(lp_mdat, ab_mdat, "length-prefixed mdat bytes must stay intact");
        assert_eq!(lp_syncs, vec![1]);
        assert_eq!(ab_syncs, vec![1]);

        // 2. HEVC: length-prefixed VPS/SPS/PPS/IDR passthrough (no seq header) must emit `hvcC`,
        // preserve payload bytes verbatim, and record the IRAP frame in `stss`.
        let vps = make_test_hevc_vps(0, 0, 1, 0x6000_0000, [0x90, 0, 0, 0, 0, 0], 120, 0, 1);
        let hsps = make_test_hevc_sps(
            0,
            0,
            1,
            0x6000_0000,
            [0x90, 0, 0, 0, 0, 0],
            120,
            0,
            1,
            1,
            128,
            96,
            false,
            0,
            0,
            false,
        );
        let hpps: [u8; 4] = [0x44, 0x01, 0xC1, 0x73]; // type 34
        let hidr: [u8; 6] = [0x26, 0x01, 0xAF, 0x01, 0x02, 0x03]; // type 19 (IDR_W_RADL)
        let htrail: [u8; 5] = [0x02, 0x01, 0xD0, 0x01, 0x02]; // type 1 (TRAIL_R)

        let hlp0 = pack_lp(&[&vps, &hsps, &hpps, &hidr]);
        let hlp1 = pack_lp(&[&htrail]);
        let hab0 = pack_annex_b(&[&vps, &hsps, &hpps, &hidr]);
        let hab1 = pack_annex_b(&[&htrail]);

        let write_hevc = |s0: &[u8], s1: &[u8]| -> Vec<u8> {
            let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
            let url = wide("hevc_cfg.mp4");
            let mut sw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
                S_OK
            );
            com_call_release(bs);
            let mt = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
            let mut idx = 0u32;
            assert_eq!(
                com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
                S_OK
            );
            com_call_release(mt);
            assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
            let sample0 = make_sample_1d(s0, 0, 333_333, false);
            let sample1 = make_sample_1d(s1, 333_333, 333_333, false);
            assert_eq!(com_call_slot(sw, 6, 0, sample0 as u64, 0), S_OK);
            assert_eq!(com_call_slot(sw, 6, 0, sample1 as u64, 0), S_OK);
            com_call_release(sample0);
            com_call_release(sample1);
            assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
            com_call_release(sw);
            let data = st.lock().unwrap().data.clone();
            data
        };

        let hlp_mp4 = write_hevc(&hlp0, &hlp1);
        let hab_mp4 = write_hevc(&hab0, &hab1);

        let extract_hvcc_and_stss = |mp4: &[u8]| -> (Vec<u8>, Vec<u8>, Vec<u32>) {
            let top = parse_mp4_boxes(mp4);
            let mdat = find_box(&top, b"mdat").unwrap().payload.to_vec();
            let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
            let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            let stsd = find_box(&stbl, b"stsd").unwrap();
            let entries = parse_mp4_boxes(&stsd.payload[8..]);
            let hvc1 = find_box(&entries, b"hvc1").expect("missing hvc1");
            let hvc1_sub = parse_mp4_boxes(&hvc1.payload[78..]);
            let hvcc = find_box(&hvc1_sub, b"hvcC")
                .expect("missing hvcC")
                .payload
                .to_vec();
            let stss = find_box(&stbl, b"stss").expect("missing stss");
            let cnt = u32::from_be_bytes(stss.payload[4..8].try_into().unwrap()) as usize;
            let syncs: Vec<u32> = (0..cnt)
                .map(|i| {
                    u32::from_be_bytes(stss.payload[8 + i * 4..12 + i * 4].try_into().unwrap())
                })
                .collect();
            (mdat, hvcc, syncs)
        };

        let (hlp_mdat, hlp_hvcc, hlp_syncs) = extract_hvcc_and_stss(&hlp_mp4);
        let (hab_mdat, hab_hvcc, hab_syncs) = extract_hvcc_and_stss(&hab_mp4);
        assert_eq!(hlp_hvcc, hab_hvcc, "length-prefixed and Annex-B HEVC must emit identical hvcC");
        assert_eq!(hlp_mdat, hab_mdat, "length-prefixed HEVC mdat bytes must stay intact");
        assert_eq!(hlp_syncs, vec![1]);
        assert_eq!(hab_syncs, vec![1]);
    }
}

#[test]
fn mp4_passthrough_preserves_decoder_config_from_input_media_type() {
    unsafe {
        let sps: [u8; 7] = [0x67, 0x42, 0xE0, 0x1E, 0xDA, 0x05, 0x82];
        let pps: [u8; 4] = [0x68, 0xCE, 0x38, 0x80];
        let mut h264_seq = Vec::new();
        h264_seq.extend_from_slice(&[0, 0, 0, 1]);
        h264_seq.extend_from_slice(&sps);
        h264_seq.extend_from_slice(&[0, 0, 0, 1]);
        h264_seq.extend_from_slice(&pps);

        let vps = make_test_hevc_vps(0, 0, 1, 0x6000_0000, [0x90, 0, 0, 0, 0, 0], 120, 0, 1);
        let hsps = make_test_hevc_sps(
            0,
            0,
            1,
            0x6000_0000,
            [0x90, 0, 0, 0, 0, 0],
            120,
            0,
            1,
            1,
            128,
            96,
            false,
            0,
            0,
            false,
        );
        let hpps: [u8; 4] = [0x44, 0x01, 0xC1, 0x73];
        let mut hevc_seq = Vec::new();
        for nal in [vps.as_slice(), hsps.as_slice(), &hpps[..]] {
            hevc_seq.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            hevc_seq.extend_from_slice(nal);
        }

        // Custom 4-byte HE-AAC AudioSpecificConfig inside a 16-byte HEAACWAVEINFO blob.
        let custom_asc: [u8; 4] = [0x11, 0x90, 0x56, 0xE5];
        let mut heaac_user_data = vec![0u8; 12];
        heaac_user_data.extend_from_slice(&custom_asc);

        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("input_cfg_passthrough.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        // Add H.264, HEVC, and AAC target streams WITHOUT sequence headers / user data.
        let mut h264_idx = 0u32;
        let h264_out = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        assert_eq!(
            com_call_slot(sw, 3, h264_out as u64, (&mut h264_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(h264_out);

        let mut hevc_idx = 0u32;
        let hevc_out = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
        assert_eq!(
            com_call_slot(sw, 3, hevc_out as u64, (&mut hevc_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(hevc_out);

        let mut aac_idx = 0u32;
        let aac_out = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        assert_eq!(
            com_call_slot(sw, 3, aac_out as u64, (&mut aac_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(aac_out);

        // Supply out-of-band decoder configs solely on SetInputMediaType.
        let h264_in = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        set_blob(h264_in, &super::MF_MT_MPEG_SEQUENCE_HEADER, &h264_seq);
        assert_eq!(com_call_slot(sw, 4, h264_idx as u64, h264_in as u64, 0), S_OK);
        com_call_release(h264_in);

        let hevc_in = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
        set_blob(hevc_in, &super::MF_MT_MPEG_SEQUENCE_HEADER, &hevc_seq);
        assert_eq!(com_call_slot(sw, 4, hevc_idx as u64, hevc_in as u64, 0), S_OK);
        com_call_release(hevc_in);

        let aac_in = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        set_blob(aac_in, &crate::misc::mfplat::MF_MT_USER_DATA, &heaac_user_data);
        assert_eq!(com_call_slot(sw, 4, aac_idx as u64, aac_in as u64, 0), S_OK);
        com_call_release(aac_in);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Write slice-only video samples (no inline SPS/PPS/VPS) and a raw AAC access unit.
        let h264_slice = [0u8, 0, 0, 5, 0x65, 0x88, 0x84, 0x21, 0xA0];
        let s_h264 = make_sample_1d(&h264_slice, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, h264_idx as u64, s_h264 as u64, 0), S_OK);
        com_call_release(s_h264);

        let hevc_slice = [0u8, 0, 0, 6, 0x26, 0x01, 0xAF, 0x01, 0x02, 0x03];
        let s_hevc = make_sample_1d(&hevc_slice, 0, 333_333, true);
        assert_eq!(com_call_slot(sw, 6, hevc_idx as u64, s_hevc as u64, 0), S_OK);
        com_call_release(s_hevc);

        let aac_au = [0x21u8, 0x10, 0x04, 0x60, 0x8C, 0x1C];
        let s_aac = make_sample_1d(&aac_au, 0, 213_333, true);
        assert_eq!(com_call_slot(sw, 6, aac_idx as u64, s_aac as u64, 0), S_OK);
        com_call_release(s_aac);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let guard = st.lock().unwrap();
        let top = parse_mp4_boxes(&guard.data);
        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let traks: Vec<_> = moov.iter().filter(|b| &b.fourcc == b"trak").collect();
        assert_eq!(traks.len(), 3);

        // Track 0 (H.264): must contain `avcC` built from SetInputMediaType's SPS/PPS.
        let t0_stsd = {
            let trak = parse_mp4_boxes(traks[0].payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            find_box(&stbl, b"stsd").unwrap().payload.to_vec()
        };
        let t0_entries = parse_mp4_boxes(&t0_stsd[8..]);
        let avc1 = find_box(&t0_entries, b"avc1").expect("missing avc1");
        let avc1_sub = parse_mp4_boxes(&avc1.payload[78..]);
        let avcc = find_box(&avc1_sub, b"avcC")
            .expect("SetInputMediaType H.264 seq header must produce avcC");
        assert!(avcc.payload.windows(sps.len()).any(|w| w == sps));
        assert!(avcc.payload.windows(pps.len()).any(|w| w == pps));

        // Track 1 (HEVC): must contain `hvcC` built from SetInputMediaType's VPS/SPS/PPS.
        let t1_stsd = {
            let trak = parse_mp4_boxes(traks[1].payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            find_box(&stbl, b"stsd").unwrap().payload.to_vec()
        };
        let t1_entries = parse_mp4_boxes(&t1_stsd[8..]);
        let hvc1 = find_box(&t1_entries, b"hvc1").expect("missing hvc1");
        let hvc1_sub = parse_mp4_boxes(&hvc1.payload[78..]);
        let hvcc = find_box(&hvc1_sub, b"hvcC")
            .expect("SetInputMediaType HEVC seq header must produce hvcC");
        assert!(hvcc.payload.windows(vps.len()).any(|w| w == vps));
        assert!(hvcc.payload.windows(hsps.len()).any(|w| w == hsps));
        assert!(hvcc.payload.windows(hpps.len()).any(|w| w == hpps));

        // Track 2 (AAC): `esds` must contain SetInputMediaType's custom 4-byte AudioSpecificConfig.
        let t2_stsd = {
            let trak = parse_mp4_boxes(traks[2].payload);
            let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
            let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
            let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
            find_box(&stbl, b"stsd").unwrap().payload.to_vec()
        };
        let t2_entries = parse_mp4_boxes(&t2_stsd[8..]);
        let mp4a = find_box(&t2_entries, b"mp4a").expect("missing mp4a");
        let mp4a_sub = parse_mp4_boxes(&mp4a.payload[28..]);
        let esds = find_box(&mp4a_sub, b"esds").expect("missing esds");
        assert!(
            esds.payload.windows(custom_asc.len()).any(|w| w == custom_asc),
            "SetInputMediaType AAC MF_MT_USER_DATA must populate esds AudioSpecificConfig"
        );
    }
}

#[test]
fn avi_annex_b_passthrough_prepends_out_of_band_param_sets_on_keyframes() {
    fn find_avi_chunks(avi: &[u8], tag: &[u8; 4]) -> Vec<Vec<u8>> {
        let movi_pos = avi
            .windows(4)
            .position(|w| w == b"movi")
            .expect("missing movi");
        let movi_size =
            u32::from_le_bytes(avi[movi_pos - 4..movi_pos].try_into().unwrap()) as usize;
        let movi_end = movi_pos + movi_size;
        let mut off = movi_pos + 4;
        let mut chunks = Vec::new();
        while off + 8 <= movi_end {
            let id = &avi[off..off + 4];
            let sz = u32::from_le_bytes(avi[off + 4..off + 8].try_into().unwrap()) as usize;
            let payload_start = off + 8;
            let payload_end = (payload_start + sz).min(movi_end);
            if id == tag {
                chunks.push(avi[payload_start..payload_end].to_vec());
            }
            off = payload_start + sz + (sz & 1);
        }
        chunks
    }

    unsafe {
        // 1. H.264 AVI with raw `avcC` sequence header on target media type and Annex-B slice samples.
        let sps: [u8; 7] = [0x67, 0x42, 0xE0, 0x1E, 0xDA, 0x05, 0x82];
        let pps: [u8; 4] = [0x68, 0xCE, 0x38, 0x80];
        let avcc = super::codecs::build_avcc_from_sps_pps(&[sps.to_vec()], &[pps.to_vec()])
            .expect("valid avcC");

        let idr_annex_b = vec![0u8, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0xA0];
        let p_annex_b = vec![0u8, 0, 0, 1, 0x41, 0x9A, 0x11, 0x22, 0x33];
        let mut idr_with_inline = Vec::new();
        idr_with_inline.extend_from_slice(&[0, 0, 0, 1]);
        idr_with_inline.extend_from_slice(&sps);
        idr_with_inline.extend_from_slice(&[0, 0, 0, 1]);
        idr_with_inline.extend_from_slice(&pps);
        idr_with_inline.extend_from_slice(&idr_annex_b);

        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("h264_annex_b_oob.avi");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        set_blob(mt, &super::MF_MT_MPEG_SEQUENCE_HEADER, &avcc);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        let dur = 333_333i64;
        for (i, (bytes, clean)) in [
            (&idr_annex_b, true),
            (&p_annex_b, false),
            (&idr_annex_b, false), // IDR auto-detected even when CleanPoint=false
            (&idr_with_inline, true),
        ]
        .into_iter()
        .enumerate()
        {
            let s = make_sample_1d(bytes, (i as i64) * dur, dur, clean);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let avi = st.lock().unwrap().data.clone();
        let chunks = find_avi_chunks(&avi, b"00dc");
        assert_eq!(chunks.len(), 4);
        assert_eq!(
            chunks[0], idr_with_inline,
            "first Annex-B H.264 AVI keyframe must prepend out-of-band SPS/PPS"
        );
        assert_eq!(
            chunks[1], p_annex_b,
            "non-keyframe Annex-B H.264 AVI sample must not repeat SPS/PPS"
        );
        assert_eq!(
            chunks[2], idr_with_inline,
            "subsequent Annex-B H.264 IDR frame must prepend out-of-band SPS/PPS"
        );
        assert_eq!(
            chunks[3], idr_with_inline,
            "Annex-B H.264 keyframe already containing SPS/PPS must not duplicate them"
        );

        // 2. HEVC AVI with raw `hvcC` supplied via SetInputMediaType and Annex-B slice samples.
        let vps = make_test_hevc_vps(0, 0, 1, 0x6000_0000, [0x90, 0, 0, 0, 0, 0], 120, 0, 1);
        let hsps = make_test_hevc_sps(
            0,
            0,
            1,
            0x6000_0000,
            [0x90, 0, 0, 0, 0, 0],
            120,
            0,
            1,
            1,
            128,
            96,
            false,
            0,
            0,
            false,
        );
        let hpps: [u8; 4] = [0x44, 0x01, 0xC1, 0x73];
        let hvcc = super::muxer::build_hvcc_from_param_sets(
            &[vps.clone()],
            &[hsps.clone()],
            &[hpps.to_vec()],
        )
        .expect("valid hvcC");
        let hidr = vec![0u8, 0, 0, 1, 0x26, 0x01, 0xAF, 0x01, 0x02, 0x03];
        let htrail = vec![0u8, 0, 0, 1, 0x02, 0x01, 0xD0, 0x01, 0x02];
        let mut expected_hevc_kf = Vec::new();
        for ps in [vps.as_slice(), hsps.as_slice(), &hpps[..]] {
            expected_hevc_kf.extend_from_slice(&[0, 0, 0, 1]);
            expected_hevc_kf.extend_from_slice(ps);
        }
        expected_hevc_kf.extend_from_slice(&hidr);

        let (bs2, st2, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url2 = wide("hevc_annex_b_oob.avi");
        let mut sw2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url2.as_ptr(), bs2, std::ptr::null_mut(), &mut sw2),
            S_OK
        );
        com_call_release(bs2);

        let out_mt = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
        let mut idx2 = 0u32;
        assert_eq!(
            com_call_slot(sw2, 3, out_mt as u64, (&mut idx2 as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt);

        let in_mt = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
        set_blob(in_mt, &super::MF_MT_MPEG_SEQUENCE_HEADER, &hvcc);
        assert_eq!(com_call_slot(sw2, 4, 0, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw2, 5, 0, 0, 0), S_OK);
        let hs0 = make_sample_1d(&hidr, 0, dur, false);
        let hs1 = make_sample_1d(&htrail, dur, dur, false);
        assert_eq!(com_call_slot(sw2, 6, 0, hs0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw2, 6, 0, hs1 as u64, 0), S_OK);
        com_call_release(hs0);
        com_call_release(hs1);
        assert_eq!(com_call_slot(sw2, 11, 0, 0, 0), S_OK);
        com_call_release(sw2);

        let avi2 = st2.lock().unwrap().data.clone();
        let chunks2 = find_avi_chunks(&avi2, b"00dc");
        assert_eq!(chunks2.len(), 2);
        assert_eq!(
            chunks2[0], expected_hevc_kf,
            "first Annex-B HEVC AVI keyframe must prepend out-of-band VPS/SPS/PPS"
        );
        assert_eq!(
            chunks2[1], htrail,
            "non-keyframe Annex-B HEVC AVI sample must stay unchanged"
        );
    }
}

struct TestBitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits_in_cur: u8,
}

impl TestBitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            bits_in_cur: 0,
        }
    }

    fn write_bits(&mut self, val: u32, n: u8) {
        for i in (0..n).rev() {
            let bit = ((val >> i) & 1) as u8;
            self.cur = (self.cur << 1) | bit;
            self.bits_in_cur += 1;
            if self.bits_in_cur == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.bits_in_cur = 0;
            }
        }
    }

    fn write_ue(&mut self, val: u32) {
        let code_num = (val as u64) + 1;
        let bits = 64 - code_num.leading_zeros() as u8;
        let leading_zeros = bits - 1;
        self.write_bits(0, leading_zeros);
        self.write_bits(code_num as u32, bits);
    }

    fn finish_rbsp(mut self) -> Vec<u8> {
        self.write_bits(1, 1); // rbsp_stop_one_bit
        if self.bits_in_cur > 0 {
            self.cur <<= 8 - self.bits_in_cur;
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

fn rbsp_to_hevc_nal(nal_type: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut nal = Vec::with_capacity(2 + rbsp.len() + 8);
    nal.push((nal_type & 0x3F) << 1);
    nal.push(0x01); // nuh_layer_id=0, nuh_temporal_id_plus1=1
    let mut zeros = 0u8;
    for &b in rbsp {
        if zeros >= 2 && b <= 0x03 {
            nal.push(0x03); // emulation_prevention_three_byte
            zeros = 0;
        }
        nal.push(b);
        zeros = if b == 0 { zeros.saturating_add(1) } else { 0 };
    }
    nal
}

#[allow(clippy::too_many_arguments)]
fn write_test_hevc_ptl(
    bw: &mut TestBitWriter,
    profile_space: u8,
    tier_flag: u8,
    profile_idc: u8,
    compat_flags: u32,
    constraint_flags: [u8; 6],
    level_idc: u8,
    max_sub_layers_minus1: u8,
    include_sub_layer_entries: bool,
) {
    bw.write_bits(profile_space as u32, 2);
    bw.write_bits(tier_flag as u32, 1);
    bw.write_bits(profile_idc as u32, 5);
    bw.write_bits(compat_flags, 32);
    for b in constraint_flags {
        bw.write_bits(b as u32, 8);
    }
    bw.write_bits(level_idc as u32, 8);
    for _ in 0..max_sub_layers_minus1 {
        let p = u32::from(include_sub_layer_entries);
        bw.write_bits(p, 1); // sub_layer_profile_present_flag
        bw.write_bits(p, 1); // sub_layer_level_present_flag
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            bw.write_bits(0, 2); // reserved_zero_2bits
        }
    }
    if include_sub_layer_entries {
        for _ in 0..max_sub_layers_minus1 {
            // 88-bit sub_layer profile + 8-bit sub_layer_level_idc
            bw.write_bits(profile_idc as u32, 8);
            bw.write_bits(compat_flags, 32);
            for b in constraint_flags {
                bw.write_bits(b as u32, 8);
            }
            bw.write_bits(level_idc.saturating_sub(3) as u32, 8);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_test_hevc_vps(
    profile_space: u8,
    tier_flag: u8,
    profile_idc: u8,
    compat_flags: u32,
    constraint_flags: [u8; 6],
    level_idc: u8,
    max_sub_layers_minus1: u8,
    temporal_id_nested: u8,
) -> Vec<u8> {
    let mut bw = TestBitWriter::new();
    bw.write_bits(0, 4); // vps_video_parameter_set_id
    bw.write_bits(3, 2); // base_layer_internal + base_layer_available
    bw.write_bits(0, 6); // vps_max_layers_minus1
    bw.write_bits(max_sub_layers_minus1 as u32, 3);
    bw.write_bits(temporal_id_nested as u32, 1);
    bw.write_bits(0xFFFF, 16); // vps_reserved_0xffff_16bits
    write_test_hevc_ptl(
        &mut bw,
        profile_space,
        tier_flag,
        profile_idc,
        compat_flags,
        constraint_flags,
        level_idc,
        max_sub_layers_minus1,
        false,
    );
    rbsp_to_hevc_nal(32, &bw.finish_rbsp())
}

#[allow(clippy::too_many_arguments)]
fn make_test_hevc_sps(
    profile_space: u8,
    tier_flag: u8,
    profile_idc: u8,
    compat_flags: u32,
    constraint_flags: [u8; 6],
    level_idc: u8,
    max_sub_layers_minus1: u8,
    temporal_id_nested: u8,
    chroma_format_idc: u32,
    width: u32,
    height: u32,
    conformance_window: bool,
    bit_depth_luma_minus8: u32,
    bit_depth_chroma_minus8: u32,
    include_sub_layer_entries: bool,
) -> Vec<u8> {
    let mut bw = TestBitWriter::new();
    bw.write_bits(0, 4); // sps_video_parameter_set_id
    bw.write_bits(max_sub_layers_minus1 as u32, 3);
    bw.write_bits(temporal_id_nested as u32, 1);
    write_test_hevc_ptl(
        &mut bw,
        profile_space,
        tier_flag,
        profile_idc,
        compat_flags,
        constraint_flags,
        level_idc,
        max_sub_layers_minus1,
        include_sub_layer_entries,
    );
    bw.write_ue(0); // sps_seq_parameter_set_id
    bw.write_ue(chroma_format_idc);
    if chroma_format_idc == 3 {
        bw.write_bits(0, 1); // separate_colour_plane_flag
    }
    bw.write_ue(width);
    bw.write_ue(height);
    if conformance_window {
        bw.write_bits(1, 1);
        bw.write_ue(0);
        bw.write_ue(0);
        bw.write_ue(0);
        bw.write_ue(4); // crop 8px bottom (e.g. 1088 -> 1080)
    } else {
        bw.write_bits(0, 1);
    }
    bw.write_ue(bit_depth_luma_minus8);
    bw.write_ue(bit_depth_chroma_minus8);
    bw.write_ue(4); // log2_max_pic_order_cnt_lsb_minus4
    rbsp_to_hevc_nal(33, &bw.finish_rbsp())
}

#[test]
fn mp4_hevc_hvcc_derives_profile_tier_level_depth_chroma_and_layers() {
    // 1. Main 10, High Tier, Level 5.1 (153), 10-bit 4:2:0, 3 temporal layers, non-nested,
    //    with sub-layer PTL entries, conformance crop window, and emulation prevention bytes.
    let cflags_m10 = [0xB0, 0x00, 0x00, 0x00, 0x00, 0x01];
    let vps_m10 = make_test_hevc_vps(0, 1, 2, 0x2000_0000, cflags_m10, 153, 2, 0);
    let sps_m10 = make_test_hevc_sps(
        0,
        1,
        2,
        0x2000_0000,
        cflags_m10,
        153,
        2,
        0,
        1,    // 4:2:0
        3840, // 4K
        2160,
        true, // conformance window present
        2,    // 10-bit luma
        2,    // 10-bit chroma
        true, // sub-layer profile+level entries present
    );
    // Confirm emulation prevention bytes (`00 00 03`) were actually exercised in the NAL!
    assert!(
        sps_m10.windows(3).any(|w| w == [0x00, 0x00, 0x03]),
        "test SPS should exercise 00 00 03 emulation prevention removal"
    );
    let pps: Vec<u8> = vec![0x44, 0x01, 0xC1, 0x73];
    let hvcc_m10 =
        super::muxer::build_hvcc_from_param_sets(&[vps_m10], &[sps_m10], &[pps.clone()])
            .expect("Main10 hvcC");
    assert_eq!(hvcc_m10[0], 1); // configurationVersion
    assert_eq!(hvcc_m10[1], (1 << 5) | 2); // space=0, tier=1 (High), profile_idc=2 (Main 10)
    assert_eq!(
        u32::from_be_bytes(hvcc_m10[2..6].try_into().unwrap()),
        0x2000_0000
    );
    assert_eq!(&hvcc_m10[6..12], &cflags_m10);
    assert_eq!(hvcc_m10[12], 153); // Level 5.1
    assert_eq!(hvcc_m10[16] & 0x03, 1); // chromaFormat = 4:2:0
    assert_eq!(hvcc_m10[17] & 0x07, 2); // bitDepthLumaMinus8 = 2 (10-bit)
    assert_eq!(hvcc_m10[18] & 0x07, 2); // bitDepthChromaMinus8 = 2 (10-bit)
    assert_eq!((hvcc_m10[21] >> 3) & 0x07, 3); // numTemporalLayers = 3
    assert_eq!((hvcc_m10[21] >> 2) & 0x01, 0); // temporalIdNested = 0
    assert_eq!(hvcc_m10[21] & 0x03, 3); // lengthSizeMinusOne = 3 (4-byte NAL len)

    // 2. Main 4:2:2 12-bit (RExt profile_idc=4), Main Tier, Level 5.2 (156), 1 temporal layer, nested.
    let cflags_rext = [0x90, 0x20, 0x00, 0x00, 0x00, 0x00];
    let sps_422_12 = make_test_hevc_sps(
        0,
        0,
        4,
        0x0800_0000,
        cflags_rext,
        156,
        0,
        1,
        2, // 4:2:2
        1920,
        1088,
        true,
        4, // 12-bit luma
        4, // 12-bit chroma
        false,
    );
    let hvcc_422 =
        super::muxer::build_hvcc_from_param_sets(&[], &[sps_422_12], &[pps]).expect("RExt hvcC");
    assert_eq!(hvcc_422[1], 4); // space=0, tier=0, profile_idc=4
    assert_eq!(
        u32::from_be_bytes(hvcc_422[2..6].try_into().unwrap()),
        0x0800_0000
    );
    assert_eq!(&hvcc_422[6..12], &cflags_rext);
    assert_eq!(hvcc_422[12], 156); // Level 5.2
    assert_eq!(hvcc_422[16] & 0x03, 2); // chromaFormat = 4:2:2
    assert_eq!(hvcc_422[17] & 0x07, 4); // bitDepthLumaMinus8 = 4 (12-bit)
    assert_eq!(hvcc_422[18] & 0x07, 4); // bitDepthChromaMinus8 = 4 (12-bit)
    assert_eq!((hvcc_422[21] >> 3) & 0x07, 1); // numTemporalLayers = 1
    assert_eq!((hvcc_422[21] >> 2) & 0x01, 1); // temporalIdNested = 1

    // 3. Cross-check against a REAL Apple VideoToolbox HEVC hardware-encoded `hvcC`:
    //    extract VPS/SPS/PPS from VideoToolbox's `hvcC` and verify every derived header field
    //    matches VideoToolbox's own `hvcC`!
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut enc = super::codecs::AppleVideoEncoder::new(
            super::codecs::VideoCodec::Hevc,
            super::codecs::VideoInputFormat::Nv12,
            128,
            96,
            30,
            1,
            Some(500_000),
        )
        .expect("VideoToolbox HEVC encoder");
        let nv12 = fill_nv12_frame(128, 96, 42);
        let _ = enc.encode_frame(&nv12, None, 0, 333_333).unwrap();
        let _ = enc.flush().unwrap();
        let vt_hvcc = enc.codec_config().expect("VideoToolbox hvcC");
        let param_sets = super::muxer::extract_param_sets_from_hvcc(&vt_hvcc);
        let vps_list: Vec<Vec<u8>> = param_sets
            .iter()
            .filter(|n| !n.is_empty() && ((n[0] >> 1) & 0x3F) == 32)
            .cloned()
            .collect();
        let sps_list: Vec<Vec<u8>> = param_sets
            .iter()
            .filter(|n| !n.is_empty() && ((n[0] >> 1) & 0x3F) == 33)
            .cloned()
            .collect();
        let pps_list: Vec<Vec<u8>> = param_sets
            .iter()
            .filter(|n| !n.is_empty() && ((n[0] >> 1) & 0x3F) == 34)
            .cloned()
            .collect();
        let built = super::muxer::build_hvcc_from_param_sets(&vps_list, &sps_list, &pps_list)
            .expect("derived hvcC from VideoToolbox param sets");
        // Profile/tier/level/compatibility/constraint bytes (1..13) must match VideoToolbox exactly!
        assert_eq!(&built[0..13], &vt_hvcc[0..13]);
        // Chroma format, luma/chroma bit depths, and temporal layer/nesting/NAL length bytes!
        assert_eq!(built[16] & 0x03, vt_hvcc[16] & 0x03);
        assert_eq!(built[17] & 0x07, vt_hvcc[17] & 0x07);
        assert_eq!(built[18] & 0x07, vt_hvcc[18] & 0x07);
        assert_eq!((built[21] >> 3) & 0x07, (vt_hvcc[21] >> 3) & 0x07); // numTemporalLayers
        assert_eq!(built[21] & 0x03, vt_hvcc[21] & 0x03); // lengthSizeMinusOne
        // When numTemporalLayers == 1, H.265 mandates sps_temporal_id_nesting_flag == 1
        // (CoreMedia may leave the optional hvcC bit 0 meaning "0 or 1", whereas SPS yields 1).
        if ((built[21] >> 3) & 0x07) == 1 {
            assert_eq!((built[21] >> 2) & 0x01, 1);
        } else {
            assert_eq!((built[21] >> 2) & 0x01, (vt_hvcc[21] >> 2) & 0x01);
        }
    }
}

#[test]
fn mp4_and_avi_normalize_1byte_and_2byte_avcc_hvcc_nal_lengths() {
    unsafe {
        let sps: [u8; 7] = [0x67, 0x42, 0xE0, 0x1E, 0xDA, 0x05, 0x82];
        let pps: [u8; 4] = [0x68, 0xCE, 0x38, 0x80];
        let mut avcc_2b =
            super::codecs::build_avcc_from_sps_pps(&[sps.to_vec()], &[pps.to_vec()]).unwrap();
        // Declare 2-byte NAL lengths (`lengthSizeMinusOne = 1` -> 0xFD).
        avcc_2b[4] = 0xFD;

        // 1. MP4 H.264 with 2-byte `avcC` receiving Annex-B passthrough + 2-byte length-prefixed
        //    passthrough must normalize both `avcC[4]` to 4-byte (`lengthSizeMinusOne = 3`) and
        //    every `mdat` sample to 4-byte NAL length prefixes.
        let annex_b_slice = [0u8, 0, 0, 1, 0x65, 0x88, 0x99];
        let lp2_slice = [0u8, 3, 0x41, 0x9A, 0x55]; // 2-byte length prefix = 3
        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("avcc_2byte.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        set_blob(mt, &super::MF_MT_MPEG_SEQUENCE_HEADER, &avcc_2b);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        let s0 = make_sample_1d(&annex_b_slice, 0, 333_333, true);
        let s1 = make_sample_1d(&lp2_slice, 333_333, 333_333, false);
        assert_eq!(com_call_slot(sw, 6, 0, s0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s0);
        com_call_release(s1);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let mp4 = st.lock().unwrap().data.clone();
        let top = parse_mp4_boxes(&mp4);
        let mdat = find_box(&top, b"mdat").unwrap();
        let mut expected_mdat = Vec::new();
        expected_mdat.extend_from_slice(&[0, 0, 0, 3, 0x65, 0x88, 0x99]);
        expected_mdat.extend_from_slice(&[0, 0, 0, 3, 0x41, 0x9A, 0x55]);
        assert_eq!(mdat.payload, expected_mdat.as_slice());

        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
        let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
        let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
        let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
        let stsd = find_box(&stbl, b"stsd").unwrap();
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let avc1 = find_box(&entries, b"avc1").unwrap();
        let avc1_sub = parse_mp4_boxes(&avc1.payload[78..]);
        let avcc_out = find_box(&avc1_sub, b"avcC").unwrap();
        assert_eq!(
            avcc_out.payload[4] & 0x03,
            3,
            "normalized MP4 avcC must declare 4-byte NAL length prefixes"
        );

        // 2. MP4 HEVC with 1-byte `hvcC` receiving Annex-B passthrough must normalize `hvcC[21]`
        //    to `lengthSizeMinusOne = 3` and emit 4-byte NAL lengths in `mdat`.
        let vps = make_test_hevc_vps(0, 0, 1, 0x6000_0000, [0x90, 0, 0, 0, 0, 0], 120, 0, 1);
        let hsps = make_test_hevc_sps(
            0,
            0,
            1,
            0x6000_0000,
            [0x90, 0, 0, 0, 0, 0],
            120,
            0,
            1,
            1,
            128,
            96,
            false,
            0,
            0,
            false,
        );
        let hpps: [u8; 4] = [0x44, 0x01, 0xC1, 0x73];
        let mut hvcc_1b =
            super::muxer::build_hvcc_from_param_sets(&[vps], &[hsps], &[hpps.to_vec()]).unwrap();
        hvcc_1b[21] &= 0xFC; // declare 1-byte NAL lengths (`lengthSizeMinusOne = 0`)

        let (bs2, st2, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url2 = wide("hvcc_1byte.mp4");
        let mut sw2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url2.as_ptr(), bs2, std::ptr::null_mut(), &mut sw2),
            S_OK
        );
        com_call_release(bs2);

        let hmt = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
        set_blob(hmt, &super::MF_MT_MPEG_SEQUENCE_HEADER, &hvcc_1b);
        let mut hidx = 0u32;
        assert_eq!(
            com_call_slot(sw2, 3, hmt as u64, (&mut hidx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(hmt);
        assert_eq!(com_call_slot(sw2, 5, 0, 0, 0), S_OK);
        let hidr = [0u8, 0, 0, 1, 0x26, 0x01, 0xAF, 0x01];
        let hs = make_sample_1d(&hidr, 0, 333_333, true);
        assert_eq!(com_call_slot(sw2, 6, 0, hs as u64, 0), S_OK);
        com_call_release(hs);
        assert_eq!(com_call_slot(sw2, 11, 0, 0, 0), S_OK);
        com_call_release(sw2);

        let hmp4 = st2.lock().unwrap().data.clone();
        let htop = parse_mp4_boxes(&hmp4);
        assert_eq!(
            find_box(&htop, b"mdat").unwrap().payload,
            &[0, 0, 0, 4, 0x26, 0x01, 0xAF, 0x01]
        );
        let hmoov = parse_mp4_boxes(find_box(&htop, b"moov").unwrap().payload);
        let htrak = parse_mp4_boxes(find_box(&hmoov, b"trak").unwrap().payload);
        let hmdia = parse_mp4_boxes(find_box(&htrak, b"mdia").unwrap().payload);
        let hminf = parse_mp4_boxes(find_box(&hmdia, b"minf").unwrap().payload);
        let hstbl = parse_mp4_boxes(find_box(&hminf, b"stbl").unwrap().payload);
        let hstsd = find_box(&hstbl, b"stsd").unwrap();
        let hentries = parse_mp4_boxes(&hstsd.payload[8..]);
        let hvc1 = find_box(&hentries, b"hvc1").unwrap();
        let hvc1_sub = parse_mp4_boxes(&hvc1.payload[78..]);
        let hvcc_out = find_box(&hvc1_sub, b"hvcC").unwrap();
        assert_eq!(
            hvcc_out.payload[21] & 0x03,
            3,
            "normalized MP4 hvcC must declare 4-byte NAL length prefixes"
        );

        // 3. Invalid 3-byte length size (`lengthSizeMinusOne == 2`) in `avcC` / `hvcC` must be
        //    rejected with MF_E_INVALIDMEDIATYPE at AddStream.
        let mut avcc_3b = avcc_2b.clone();
        avcc_3b[4] = 0xFE; // lengthSizeMinusOne = 2 (invalid 3-byte prefix)
        let mut hvcc_3b = hvcc_1b.clone();
        hvcc_3b[21] = (hvcc_3b[21] & 0xFC) | 0x02;
        let (bs3, _, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url3 = wide("invalid_3byte.mp4");
        let mut sw3: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url3.as_ptr(), bs3, std::ptr::null_mut(), &mut sw3),
            S_OK
        );
        com_call_release(bs3);
        let bad_h264 = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 500_000);
        set_blob(bad_h264, &super::MF_MT_MPEG_SEQUENCE_HEADER, &avcc_3b);
        let mut bad_idx = 0u32;
        assert_eq!(
            com_call_slot(sw3, 3, bad_h264 as u64, (&mut bad_idx as *mut u32) as u64, 0),
            crate::misc::mfplat::MF_E_INVALIDMEDIATYPE
        );
        com_call_release(bad_h264);
        let bad_hevc = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 500_000);
        set_blob(bad_hevc, &super::MF_MT_MPEG_SEQUENCE_HEADER, &hvcc_3b);
        assert_eq!(
            com_call_slot(sw3, 3, bad_hevc as u64, (&mut bad_idx as *mut u32) as u64, 0),
            crate::misc::mfplat::MF_E_INVALIDMEDIATYPE
        );
        com_call_release(bad_hevc);
        com_call_release(sw3);
    }
}

#[test]
fn reentrant_final_release_during_write_sample_and_marker_stays_safe() {
    #[repr(C)]
    struct ReleasingSample {
        vtbl: *const usize,
        refs: AtomicU32,
        inner: usize,            // real IMFSample*
        writer_to_release: usize, // IMFSinkWriter* released once during GetSampleTime
        released: std::sync::atomic::AtomicBool,
    }

    unsafe extern "win64" fn rs_qi(
        this: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_INVALIDARG;
        };
        let obj = &*(this as *const ReleasingSample);
        if iid == IID_IUnknown {
            obj.refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn rs_add_ref(this: usize) -> u32 {
        let obj = &*(this as *const ReleasingSample);
        obj.refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn rs_release(this: usize) -> u32 {
        let obj = &*(this as *const ReleasingSample);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            let boxed = Box::from_raw(this as *mut ReleasingSample);
            if boxed.inner != 0 {
                com_call_release(boxed.inner as *mut c_void);
            }
            0
        } else {
            prev.saturating_sub(1)
        }
    }

    unsafe extern "win64" fn rs_not_impl() -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn rs_get_u32(
        this: usize,
        key: *const Guid,
        out: *mut u32,
    ) -> HRESULT {
        let obj = &*(this as *const ReleasingSample);
        com_call_slot(obj.inner as *mut c_void, 7, key as u64, out as u64, 0)
    }

    unsafe extern "win64" fn rs_get_sample_time(this: usize, out: *mut i64) -> HRESULT {
        let obj = &*(this as *const ReleasingSample);
        if !obj.released.swap(true, Ordering::AcqRel) && obj.writer_to_release != 0 {
            // Reentrantly drop the caller's last IMFSinkWriter reference while inside WriteSample!
            com_call_release(obj.writer_to_release as *mut c_void);
        }
        com_call_slot(obj.inner as *mut c_void, 35, out as u64, 0, 0)
    }

    unsafe extern "win64" fn rs_get_sample_duration(this: usize, out: *mut i64) -> HRESULT {
        let obj = &*(this as *const ReleasingSample);
        com_call_slot(obj.inner as *mut c_void, 37, out as u64, 0, 0)
    }

    unsafe extern "win64" fn rs_convert_to_contiguous(
        this: usize,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &*(this as *const ReleasingSample);
        com_call_slot(obj.inner as *mut c_void, 41, out as u64, 0, 0)
    }

    static RS_VTBL: OnceLock<[usize; 46]> = OnceLock::new();
    let rs_vtbl = RS_VTBL.get_or_init(|| {
        let mut slots = [rs_not_impl as *const () as usize; 46];
        slots[0] = rs_qi as *const () as usize;
        slots[1] = rs_add_ref as *const () as usize;
        slots[2] = rs_release as *const () as usize;
        slots[7] = rs_get_u32 as *const () as usize; // IMFAttributes::GetUINT32
        slots[35] = rs_get_sample_time as *const () as usize; // IMFSample::GetSampleTime
        slots[37] = rs_get_sample_duration as *const () as usize; // IMFSample::GetSampleDuration
        slots[41] = rs_convert_to_contiguous as *const () as usize; // IMFSample::ConvertToContiguousBuffer
        register_vtable(slots)
    });

    unsafe {
        let (bs, bs_state, bs_live) = MockByteStream::new(0x2 | 0x4, &[]);
        let (cb, cb_log, cb_live) = MockCallback::new();
        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 3), S_OK);
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_WAVE);
        set_u32(attrs, &MF_READWRITE_ENABLE_AUTOFINALIZE, 1);
        set_unknown(attrs, &MF_SINK_WRITER_ASYNC_CALLBACK, cb);

        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        com_call_release(bs);
        com_call_release(cb);

        let pcm_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, pcm_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(pcm_mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        let payload = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let inner_sample = make_sample_1d(&payload, 0, 416, true);
        let evil_sample = Box::into_raw(Box::new(ReleasingSample {
            vtbl: rs_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            inner: inner_sample as usize,
            writer_to_release: sw as usize,
            released: std::sync::atomic::AtomicBool::new(false),
        })) as *mut c_void;

        // `sw` has refcount == 1. `evil_sample::GetSampleTime` calls `sw->Release()`, dropping
        // the caller's only reference reentrantly inside `sw_write_sample`. Because
        // `SinkWriterPin` holds a method-lifetime ref, `WriteSample` finishes safely (`S_OK`),
        // writes the PCM bytes, and then `SinkWriterPin::drop` destroys & autofinalizes `sw`.
        let hr = com_call_slot(sw, 6, 0, evil_sample as u64, 0);
        assert_eq!(hr, S_OK);
        com_call_release(evil_sample);

        // Writer must now be cleanly destroyed + autofinalized (do NOT call sw->Release again!).
        assert_eq!(bs_live.load(Ordering::Acquire), 0);
        assert_eq!(cb_live.load(Ordering::Acquire), 0);
        assert_eq!(cb_log.lock().unwrap().finalized_hr, Some(S_OK));
        let data = bs_state.lock().unwrap().data.clone();
        assert_eq!(&data[0..4], b"RIFF");
        assert_eq!(&data[8..12], b"WAVE");
        assert_eq!(&data[44..], &payload);
    }
}

#[test]
fn avi_pcm24_silence_gap_chunks_align_to_block_align() {
    unsafe {
        // 48 kHz, stereo, 24-bit PCM => block_align = 6 bytes (does not divide 65536).
        let (bs, st, _) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("pcm24_gap.avi");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 24, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(mt);
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // Write 100 frames (600 bytes) at t=0, then another 100 frames after a 0.5s gap (24,000 frames total).
        let frame_chunk = vec![0x2Au8; 100 * 6];
        let s0 = make_sample_1d(&frame_chunk, 0, 20_833, true);
        let s1 = make_sample_1d(&frame_chunk, 5_000_000, 20_833, true);
        assert_eq!(com_call_slot(sw, 6, 0, s0 as u64, 0), S_OK);
        assert_eq!(com_call_slot(sw, 6, 0, s1 as u64, 0), S_OK);
        com_call_release(s0);
        com_call_release(s1);
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let avi = st.lock().unwrap().data.clone();
        let movi_pos = avi.windows(4).position(|w| w == b"movi").unwrap();
        let movi_size =
            u32::from_le_bytes(avi[movi_pos - 4..movi_pos].try_into().unwrap()) as usize;
        let movi_end = movi_pos + movi_size;
        let mut off = movi_pos + 4;
        let mut chunk_sizes = Vec::new();
        while off + 8 <= movi_end {
            let id = &avi[off..off + 4];
            let sz = u32::from_le_bytes(avi[off + 4..off + 8].try_into().unwrap()) as usize;
            if id == b"00wb" {
                chunk_sizes.push(sz);
            }
            off += 8 + sz + (sz & 1);
        }
        // Expect initial 600B chunk + multiple 6-byte-aligned silence chunks + final 600B chunk.
        assert!(chunk_sizes.len() >= 4, "chunk_sizes={chunk_sizes:?}");
        for &sz in &chunk_sizes {
            assert_eq!(
                sz % 6,
                0,
                "every 24-bit stereo AVI PCM chunk must be divisible by 6-byte block_align; chunk_sizes={chunk_sizes:?}"
            );
        }
        // 24,000 frames gap span + 100 final frames = 24,100 frames * 6 bytes = 144,600 bytes total.
        let total: usize = chunk_sizes.iter().sum();
        assert_eq!(total, 24_100 * 6);
    }
}

#[test]
fn reentrant_io_calls_from_guest_bytestream_fail_without_deadlock() {
    #[repr(C)]
    struct ReentrantByteStream {
        vtbl: *const usize,
        refs: AtomicU32,
        writer_ptr: std::sync::atomic::AtomicUsize,
        write_calls: AtomicU32,
        reentrant_results: Arc<Mutex<Vec<HRESULT>>>,
        stats_hr: Arc<Mutex<Option<HRESULT>>>,
        data: Arc<Mutex<Vec<u8>>>,
        pos: Arc<Mutex<usize>>,
    }

    unsafe extern "win64" fn rbs_qi(
        this: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_INVALIDARG;
        };
        let obj = &*(this as *const ReentrantByteStream);
        if iid == IID_IUnknown || iid == IID_IMFByteStream {
            obj.refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn rbs_add_ref(this: usize) -> u32 {
        let obj = &*(this as *const ReentrantByteStream);
        obj.refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn rbs_release(this: usize) -> u32 {
        let obj = &*(this as *const ReentrantByteStream);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut ReentrantByteStream));
            0
        } else {
            prev.saturating_sub(1)
        }
    }

    unsafe extern "win64" fn rbs_get_caps(_this: usize, out: *mut u32) -> HRESULT {
        std::ptr::write_unaligned(out, 0x2 | 0x4); // writable | seekable
        S_OK
    }

    unsafe extern "win64" fn rbs_get_pos(this: usize, out: *mut u64) -> HRESULT {
        let obj = &*(this as *const ReentrantByteStream);
        std::ptr::write_unaligned(out, *obj.pos.lock().unwrap() as u64);
        S_OK
    }

    unsafe extern "win64" fn rbs_write(
        this: usize,
        pb: *const u8,
        cb: u32,
        pcb_written: *mut u32,
    ) -> HRESULT {
        let obj = &*(this as *const ReentrantByteStream);
        let call_n = obj.write_calls.fetch_add(1, Ordering::AcqRel);
        let sw = obj.writer_ptr.load(Ordering::Acquire) as *mut c_void;
        if !sw.is_null() && call_n < 2 {
            // Reenter I/O-taking sink writer methods synchronously from guest IMFByteStream::Write
            // during BeginWriting (call 0) and WriteSample (call 1) — must fail cleanly with
            // MF_E_INVALIDREQUEST instead of deadlocking on the non-reentrant `io` mutex!
            let hr_flush = com_call_slot(sw, 10, 0, 0, 0); // Flush(0)
            let hr_eos = com_call_slot(sw, 9, 0, 0, 0); // NotifyEndOfSegment(0)
            let hr_fin = com_call_slot(sw, 11, 0, 0, 0); // Finalize()
            let mut res = obj.reentrant_results.lock().unwrap();
            res.push(hr_flush);
            res.push(hr_eos);
            res.push(hr_fin);
            if call_n == 1 {
                // Non-I/O GetStatistics must still succeed reentrantly!
                let mut stats = MfSinkWriterStatistics {
                    cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
                    ..Default::default()
                };
                *obj.stats_hr.lock().unwrap() = Some(com_call_slot(
                    sw,
                    13,
                    0,
                    (&mut stats as *mut MfSinkWriterStatistics) as u64,
                    0,
                ));
            }
        }
        let slice = if cb == 0 || pb.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(pb, cb as usize)
        };
        let mut data = obj.data.lock().unwrap();
        let mut pos = obj.pos.lock().unwrap();
        let end = *pos + slice.len();
        if end > data.len() {
            data.resize(end, 0);
        }
        data[*pos..end].copy_from_slice(slice);
        *pos = end;
        if !pcb_written.is_null() {
            std::ptr::write_unaligned(pcb_written, slice.len() as u32);
        }
        S_OK
    }

    unsafe extern "win64" fn rbs_seek(
        this: usize,
        _origin: u32,
        offset: i64,
        _flags: u32,
        out_pos: *mut u64,
    ) -> HRESULT {
        let obj = &*(this as *const ReentrantByteStream);
        let target = offset.max(0) as usize;
        *obj.pos.lock().unwrap() = target;
        if !out_pos.is_null() {
            std::ptr::write_unaligned(out_pos, target as u64);
        }
        S_OK
    }

    unsafe extern "win64" fn rbs_flush(_this: usize) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn rbs_not_impl() -> HRESULT {
        E_NOTIMPL
    }

    static RBS_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    let vtbl = RBS_VTBL.get_or_init(|| {
        register_vtable([
            rbs_qi as *const () as usize,       // 0 QueryInterface
            rbs_add_ref as *const () as usize,  // 1 AddRef
            rbs_release as *const () as usize,  // 2 Release
            rbs_get_caps as *const () as usize, // 3 GetCapabilities
            rbs_not_impl as *const () as usize, // 4 GetLength
            rbs_not_impl as *const () as usize, // 5 SetLength
            rbs_get_pos as *const () as usize,  // 6 GetCurrentPosition
            rbs_not_impl as *const () as usize, // 7 SetCurrentPosition
            rbs_not_impl as *const () as usize, // 8 IsEndOfStream
            rbs_not_impl as *const () as usize, // 9 Read
            rbs_not_impl as *const () as usize, // 10 BeginRead
            rbs_not_impl as *const () as usize, // 11 EndRead
            rbs_write as *const () as usize,    // 12 Write
            rbs_not_impl as *const () as usize, // 13 BeginWrite
            rbs_not_impl as *const () as usize, // 14 EndWrite
            rbs_seek as *const () as usize,     // 15 Seek
            rbs_flush as *const () as usize,    // 16 Flush
            rbs_not_impl as *const () as usize, // 17 Close
        ])
    });

    unsafe {
        let reentrant_results = Arc::new(Mutex::new(Vec::new()));
        let stats_hr = Arc::new(Mutex::new(None));
        let data = Arc::new(Mutex::new(Vec::new()));
        let bs = Box::into_raw(Box::new(ReentrantByteStream {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            writer_ptr: std::sync::atomic::AtomicUsize::new(0),
            write_calls: AtomicU32::new(0),
            reentrant_results: reentrant_results.clone(),
            stats_hr: stats_hr.clone(),
            data: data.clone(),
            pos: Arc::new(Mutex::new(0)),
        }));

        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 1), S_OK);
        set_guid(attrs, &MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_WAVE);
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs as *mut c_void, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        (*bs).writer_ptr.store(sw as usize, Ordering::Release);
        com_call_release(bs as *mut c_void);

        let pcm_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, pcm_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(pcm_mt);

        // Triggers Write #0 (WAVE header) with reentrant Flush/NotifyEndOfSegment/Finalize.
        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        // Triggers Write #1 (PCM sample) with reentrant Flush/NotifyEndOfSegment/Finalize + GetStatistics.
        let payload = [0xAAu8, 0xBB, 0xCC, 0xDD, 0x11, 0x22, 0x33, 0x44];
        let s = make_sample_1d(&payload, 0, 416, true);
        assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
        com_call_release(s);
        // Outer Finalize must still succeed cleanly!
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let results = reentrant_results.lock().unwrap().clone();
        assert_eq!(results, vec![MF_E_INVALIDREQUEST; 6]);
        assert_eq!(*stats_hr.lock().unwrap(), Some(S_OK));
        let wav = data.lock().unwrap().clone();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[44..], &payload);
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[test]
fn native_video_encoder_overrides_target_mpeg_sequence_header() {
    use super::muxer::{
        build_hvcc_from_param_sets, extract_param_sets_from_avcc, extract_param_sets_from_hvcc,
        split_annex_b_nals,
    };

    unsafe {
        // Distinctive sentinel H.264 SPS/PPS & avcC that VideoToolbox will never emit.
        let sentinel_sps: [u8; 9] = [0x67, 0x42, 0xE0, 0x1E, 0xDE, 0xAD, 0xBE, 0xEF, 0x80];
        let sentinel_pps: [u8; 6] = [0x68, 0xCE, 0x38, 0xCA, 0xFE, 0x80];
        let sentinel_avcc = super::codecs::build_avcc_from_sps_pps(
            &[sentinel_sps.to_vec()],
            &[sentinel_pps.to_vec()],
        )
        .expect("sentinel avcC");

        // 1. MP4 H.264: target media type supplies sentinel avcC, input is raw RGB32 (VideoToolbox).
        let (bs, bs_state, _live) = MockByteStream::new(0x2 | 0x4, &[]);
        let url = wide("vt_overrides_target_h264.mp4");
        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url.as_ptr(), bs, std::ptr::null_mut(), &mut sw),
            S_OK
        );
        com_call_release(bs);

        let out_mt = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 600_000);
        set_blob(out_mt, &super::MF_MT_MPEG_SEQUENCE_HEADER, &sentinel_avcc);
        let mut idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, out_mt as u64, (&mut idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt);

        let in_mt = make_video_mt(&MFVideoFormat_RGB32, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw, 4, 0, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);
        for i in 0..2i64 {
            let px = fill_bgra_frame(128, 96, (i * 41) as u8);
            let s = make_sample_1d(&px, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let mp4 = bs_state.lock().unwrap().data.clone();
        let top = parse_mp4_boxes(&mp4);
        let moov = parse_mp4_boxes(find_box(&top, b"moov").unwrap().payload);
        let trak = parse_mp4_boxes(find_box(&moov, b"trak").unwrap().payload);
        let mdia = parse_mp4_boxes(find_box(&trak, b"mdia").unwrap().payload);
        let minf = parse_mp4_boxes(find_box(&mdia, b"minf").unwrap().payload);
        let stbl = parse_mp4_boxes(find_box(&minf, b"stbl").unwrap().payload);
        let stsd = find_box(&stbl, b"stsd").unwrap();
        let entries = parse_mp4_boxes(&stsd.payload[8..]);
        let avc1 = find_box(&entries, b"avc1").expect("missing avc1");
        let avc1_sub = parse_mp4_boxes(&avc1.payload[78..]);
        let avcc_payload = find_box(&avc1_sub, b"avcC").expect("missing avcC").payload;
        assert_ne!(
            avcc_payload,
            sentinel_avcc.as_slice(),
            "MP4 avcC must come from VideoToolbox, not stale target MF_MT_MPEG_SEQUENCE_HEADER"
        );
        let params = extract_param_sets_from_avcc(avcc_payload);
        assert!(params.len() >= 2, "VideoToolbox avcC must contain SPS + PPS");
        assert!(
            !params.iter().any(|p| p == &sentinel_sps[..] || p == &sentinel_pps[..]),
            "stale target H.264 SPS/PPS must not leak into MP4 avcC"
        );

        // 2. MP4 HEVC: target media type supplies sentinel hvcC, input is raw RGB32 (VideoToolbox).
        let sentinel_vps =
            make_test_hevc_vps(0, 0, 1, 0x6000_0000, [0x90, 0, 0, 0, 0, 0], 120, 0, 1);
        let sentinel_hsps = make_test_hevc_sps(
            0,
            0,
            1,
            0x6000_0000,
            [0x90, 0, 0, 0, 0, 0],
            120,
            0,
            1,
            1,
            128,
            96,
            false,
            0,
            0,
            false,
        );
        let sentinel_hpps: [u8; 6] = [0x44, 0x01, 0xC1, 0xDE, 0xAD, 0x73];
        let sentinel_hvcc = build_hvcc_from_param_sets(
            &[sentinel_vps.clone()],
            &[sentinel_hsps.clone()],
            &[sentinel_hpps.to_vec()],
        )
        .expect("sentinel hvcC");

        let (bs2, bs2_state, _live2) = MockByteStream::new(0x2 | 0x4, &[]);
        let url2 = wide("vt_overrides_target_hevc.mp4");
        let mut sw2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url2.as_ptr(), bs2, std::ptr::null_mut(), &mut sw2),
            S_OK
        );
        com_call_release(bs2);

        let out_mt2 = make_video_mt(&MFVideoFormat_HEVC, 128, 96, 30, 600_000);
        set_blob(out_mt2, &super::MF_MT_MPEG_SEQUENCE_HEADER, &sentinel_hvcc);
        let mut idx2 = 0u32;
        assert_eq!(
            com_call_slot(sw2, 3, out_mt2 as u64, (&mut idx2 as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt2);

        let in_mt2 = make_video_mt(&MFVideoFormat_RGB32, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw2, 4, 0, in_mt2 as u64, 0), S_OK);
        com_call_release(in_mt2);

        assert_eq!(com_call_slot(sw2, 5, 0, 0, 0), S_OK);
        for i in 0..2i64 {
            let px = fill_bgra_frame(128, 96, (i * 67) as u8);
            let s = make_sample_1d(&px, i * 333_333, 333_333, i == 0);
            assert_eq!(com_call_slot(sw2, 6, 0, s as u64, 0), S_OK);
            com_call_release(s);
        }
        assert_eq!(com_call_slot(sw2, 11, 0, 0, 0), S_OK);
        com_call_release(sw2);

        let mp4_hevc = bs2_state.lock().unwrap().data.clone();
        let top2 = parse_mp4_boxes(&mp4_hevc);
        let moov2 = parse_mp4_boxes(find_box(&top2, b"moov").unwrap().payload);
        let trak2 = parse_mp4_boxes(find_box(&moov2, b"trak").unwrap().payload);
        let mdia2 = parse_mp4_boxes(find_box(&trak2, b"mdia").unwrap().payload);
        let minf2 = parse_mp4_boxes(find_box(&mdia2, b"minf").unwrap().payload);
        let stbl2 = parse_mp4_boxes(find_box(&minf2, b"stbl").unwrap().payload);
        let stsd2 = find_box(&stbl2, b"stsd").unwrap();
        let entries2 = parse_mp4_boxes(&stsd2.payload[8..]);
        let hvc1 = find_box(&entries2, b"hvc1").expect("missing hvc1");
        let hvc1_sub = parse_mp4_boxes(&hvc1.payload[78..]);
        let hvcc_payload = find_box(&hvc1_sub, b"hvcC").expect("missing hvcC").payload;
        assert_ne!(
            hvcc_payload,
            sentinel_hvcc.as_slice(),
            "MP4 hvcC must come from VideoToolbox, not stale target MF_MT_MPEG_SEQUENCE_HEADER"
        );
        let hparams = extract_param_sets_from_hvcc(hvcc_payload);
        assert!(hparams.len() >= 3, "VideoToolbox hvcC must contain VPS+SPS+PPS");
        assert!(
            !hparams.iter().any(|p| p == &sentinel_hpps[..]),
            "stale target HEVC PPS must not leak into MP4 hvcC"
        );

        // 3. AVI H.264: target media type supplies Annex-B sentinel SPS/PPS, input is raw RGB32.
        let mut annex_b_sentinel = Vec::new();
        annex_b_sentinel.extend_from_slice(&[0, 0, 0, 1]);
        annex_b_sentinel.extend_from_slice(&sentinel_sps);
        annex_b_sentinel.extend_from_slice(&[0, 0, 0, 1]);
        annex_b_sentinel.extend_from_slice(&sentinel_pps);

        let (bs3, bs3_state, _live3) = MockByteStream::new(0x2 | 0x4, &[]);
        let url3 = wide("vt_overrides_target_h264.avi");
        let mut sw3: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(url3.as_ptr(), bs3, std::ptr::null_mut(), &mut sw3),
            S_OK
        );
        com_call_release(bs3);

        let out_mt3 = make_video_mt(&MFVideoFormat_H264, 128, 96, 30, 600_000);
        set_blob(out_mt3, &super::MF_MT_MPEG_SEQUENCE_HEADER, &annex_b_sentinel);
        let mut idx3 = 0u32;
        assert_eq!(
            com_call_slot(sw3, 3, out_mt3 as u64, (&mut idx3 as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt3);

        let in_mt3 = make_video_mt(&MFVideoFormat_RGB32, 128, 96, 30, 0);
        assert_eq!(com_call_slot(sw3, 4, 0, in_mt3 as u64, 0), S_OK);
        com_call_release(in_mt3);

        assert_eq!(com_call_slot(sw3, 5, 0, 0, 0), S_OK);
        let px3 = fill_bgra_frame(128, 96, 99);
        let s3 = make_sample_1d(&px3, 0, 333_333, true);
        assert_eq!(com_call_slot(sw3, 6, 0, s3 as u64, 0), S_OK);
        com_call_release(s3);
        assert_eq!(com_call_slot(sw3, 11, 0, 0, 0), S_OK);
        com_call_release(sw3);

        let avi = bs3_state.lock().unwrap().data.clone();
        let movi_pos = avi
            .windows(4)
            .position(|w| w == b"movi")
            .expect("missing movi");
        let chunk_pos = movi_pos + 4;
        assert_eq!(&avi[chunk_pos..chunk_pos + 4], b"00dc");
        let sz = u32::from_le_bytes(avi[chunk_pos + 4..chunk_pos + 8].try_into().unwrap()) as usize;
        let frame0 = &avi[chunk_pos + 8..chunk_pos + 8 + sz];
        let nals = split_annex_b_nals(frame0);
        assert!(nals.iter().any(|n| !n.is_empty() && (n[0] & 0x1F) == 7));
        assert!(nals.iter().any(|n| !n.is_empty() && (n[0] & 0x1F) == 8));
        assert!(
            !nals.iter().any(|n| *n == &sentinel_sps[..] || *n == &sentinel_pps[..]),
            "stale target Annex-B SPS/PPS must not leak into AVI VideoToolbox keyframes"
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[test]
fn aac_marker_defers_until_preceding_pcm_is_processed_and_flush_discards_pending_markers() {
    unsafe {
        let (bs, bs_state, _bs_live) = MockByteStream::new(0x2 | 0x4, &[]);
        let (cb, cb_log, _cb_live) = MockCallback::new();

        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 2), S_OK);
        set_guid(
            attrs,
            &MF_TRANSCODE_CONTAINERTYPE,
            &MFTranscodeContainerType_MPEG4,
        );
        set_unknown(attrs, &MF_SINK_WRITER_ASYNC_CALLBACK, cb);

        let mut sw: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateSinkWriterFromURL(std::ptr::null(), bs, attrs, &mut sw),
            S_OK
        );
        com_call_release(attrs);
        com_call_release(bs);
        com_call_release(cb);

        let out_mt = make_audio_mt(&MFAudioFormat_AAC, 48_000, 2, 16, 128_000);
        let mut a_idx = 0u32;
        assert_eq!(
            com_call_slot(sw, 3, out_mt as u64, (&mut a_idx as *mut u32) as u64, 0),
            S_OK
        );
        com_call_release(out_mt);
        let in_mt = make_audio_mt(&MFAudioFormat_PCM, 48_000, 2, 16, 0);
        assert_eq!(com_call_slot(sw, 4, a_idx as u64, in_mt as u64, 0), S_OK);
        com_call_release(in_mt);

        assert_eq!(com_call_slot(sw, 5, 0, 0, 0), S_OK);

        // 1. Submit 512 PCM frames (< 1024) and place marker 0x1111: must NOT fire yet!
        let pcm_512 = fill_pcm16_sine(48_000, 2, 512);
        let dur_512 = (512i64 * 10_000_000) / 48_000;
        let s0 = make_sample_1d(&pcm_512, 0, dur_512, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, s0 as u64, 0), S_OK);
        com_call_release(s0);

        assert_eq!(com_call_slot(sw, 8, a_idx as u64, 0x1111, 0), S_OK);
        assert!(
            cb_log.lock().unwrap().markers.is_empty(),
            "marker must remain pending while <1024 pre-marker PCM frames are still buffered"
        );

        // 2. Feed 3072 more PCM frames (pushing the initial 512 frames past pcm_queue AND
        // AudioToolbox AAC-LC's ~2112-frame priming delay): marker 0x1111 must now fire.
        let pcm_3072 = fill_pcm16_sine(48_000, 2, 3072);
        let dur_3072 = (3072i64 * 10_000_000) / 48_000;
        let s1 = make_sample_1d(&pcm_3072, dur_512, dur_3072, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, s1 as u64, 0), S_OK);
        com_call_release(s1);
        assert_eq!(cb_log.lock().unwrap().markers, vec![(a_idx, 0x1111)]);

        // Calling Flush after OnMarker preserves the already-processed AAC packets.
        assert_eq!(com_call_slot(sw, 10, a_idx as u64, 0, 0), S_OK);
        let mut stats = MfSinkWriterStatistics {
            cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
            ..Default::default()
        };
        assert_eq!(
            com_call_slot(
                sw,
                13,
                a_idx as u64,
                (&mut stats as *mut MfSinkWriterStatistics) as u64,
                0,
            ),
            S_OK
        );
        let processed_after_first = stats.qw_num_samples_processed;
        assert!(
            processed_after_first >= 3,
            "pre-marker audio must already be encoded & written before OnMarker fired"
        );

        // 3. Submit 512 more PCM frames, place marker 0x2222, then Flush BEFORE it processes:
        // Flush drops the queued PCM and must also drop the un-reached marker 0x2222.
        let s2 = make_sample_1d(&pcm_512, 2_000_000, dur_512, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, s2 as u64, 0), S_OK);
        com_call_release(s2);
        assert_eq!(com_call_slot(sw, 8, a_idx as u64, 0x2222, 0), S_OK);
        assert_eq!(cb_log.lock().unwrap().markers, vec![(a_idx, 0x1111)]);
        assert_eq!(com_call_slot(sw, 10, a_idx as u64, 0, 0), S_OK);
        assert_eq!(cb_log.lock().unwrap().markers, vec![(a_idx, 0x1111)]);

        // 4. Submit final 512 PCM frames, place marker 0x3333, then Finalize:
        // Finalize drains the queued PCM to EOF and fires OnMarker(0x3333) BEFORE OnFinalize.
        let s3 = make_sample_1d(&pcm_512, 4_000_000, dur_512, true);
        assert_eq!(com_call_slot(sw, 6, a_idx as u64, s3 as u64, 0), S_OK);
        com_call_release(s3);
        assert_eq!(com_call_slot(sw, 8, a_idx as u64, 0x3333, 0), S_OK);
        assert_eq!(cb_log.lock().unwrap().markers, vec![(a_idx, 0x1111)]);

        assert_eq!(com_call_slot(sw, 11, 0, 0, 0), S_OK);
        com_call_release(sw);

        let log = cb_log.lock().unwrap();
        assert_eq!(log.markers, vec![(a_idx, 0x1111), (a_idx, 0x3333)]);
        assert_eq!(log.finalized_hr, Some(S_OK));
        assert!(
            !log.marker_after_finalize,
            "pending markers drained by Finalize must fire before OnFinalize"
        );
        let mp4 = bs_state.lock().unwrap().data.clone();
        let top = parse_mp4_boxes(&mp4);
        assert!(find_box(&top, b"moov").is_some());
    }
}
