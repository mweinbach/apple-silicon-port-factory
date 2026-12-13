//! WAVE archive conformance through the public COM slots. The byte stream
//! deliberately short-writes, issues recursive flushes and preserves a prefix.
use super::*;
use crate::com::ComPtr;
use crate::misc::mf::{receive_com, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_REQUEST_SAMPLE};
use crate::misc::mferror::{
    MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST,
    MF_E_INVALID_STREAM_DATA, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
};
use crate::misc::mfplat::format_helpers::{
    MF_AUDIO_FORMAT_AAC, MF_AUDIO_FORMAT_FLOAT, MF_MT_AUDIO_CHANNEL_MASK,
    MF_MT_AUDIO_VALID_BITS_PER_SAMPLE,
};
use std::ptr::{addr_of_mut, null_mut};

unsafe fn call(obj: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj.as_ptr(), slot, args).unwrap() as HRESULT
}

unsafe fn media(subtype: &Guid, channels: u32, bits: u32) -> ComPtr {
    let mt = receive_com(|out| MFCreateMediaType(out)).unwrap();
    for (key, value) in [
        (&MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO),
        (&MF_MT_SUBTYPE, subtype),
    ] {
        assert_eq!(
            call(&mt, 24, &[key as *const _ as u64, value as *const _ as u64]),
            S_OK
        );
    }
    for (key, value) in [
        (&MF_MT_AUDIO_NUM_CHANNELS, channels),
        (&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000),
        (&MF_MT_AUDIO_BITS_PER_SAMPLE, bits),
    ] {
        assert_eq!(call(&mt, 21, &[key as *const _ as u64, value as u64]), S_OK);
    }
    mt
}

unsafe fn archive(bytes: &ComPtr, mt: &ComPtr) -> (ComPtr, ComPtr) {
    let sink = receive_com(|out| MFCreateWAVEMediaSink(bytes.as_ptr(), mt.as_ptr(), out)).unwrap();
    let stream = receive_com(|out| call(&sink, 8, &[1, out as u64])).unwrap();
    (sink, stream)
}

unsafe fn sample(data: &[u8]) -> ComPtr {
    let sample = receive_com(|out| MFCreateSample(out)).unwrap();
    let buffer = receive_com(|out| MFCreateMemoryBuffer(data.len() as u32, out)).unwrap();
    let mut ptr: *mut u8 = null_mut();
    assert_eq!(call(&buffer, 3, &[addr_of_mut!(ptr) as u64, 0, 0]), S_OK);
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    assert_eq!(call(&buffer, 4, &[]), S_OK);
    assert_eq!(call(&buffer, 6, &[data.len() as u64]), S_OK);
    assert_eq!(call(&sample, 42, &[buffer.as_ptr() as u64]), S_OK);
    sample
}

unsafe fn event(ss: &ComPtr, expected: u32) -> ComPtr {
    let event = receive_com(|out| call(ss, 3, &[1, out as u64])).unwrap();
    let mut kind = 0u32;
    assert_eq!(call(&event, 33, &[addr_of_mut!(kind) as u64]), S_OK);
    assert_eq!(kind, expected);
    event
}

#[test]
fn short_writes_nested_flush_context_and_odd_pcm_padding() {
    unsafe {
        let raw = make_test_bs();
        (*raw).limit = 3;
        *(*raw).inner.lock().unwrap() = (vec![0xa1; 9], 9);
        let bytes = ComPtr::from_raw(raw.cast()).unwrap();
        let mt = media(&MF_AUDIO_FORMAT_PCM, 1, 8);
        let (sink, stream) = archive(&bytes, &mt);
        let clock = sink.query_interface(&IID_IMFClockStateSink).unwrap();
        assert_eq!(call(&clock, 3, &[0, 0]), S_OK);
        event(&stream, ME_STREAM_SINK_STARTED);
        event(&stream, ME_STREAM_SINK_REQUEST_SAMPLE);
        let audio = sample(&[0x7f, 0xa0, 0x33]);
        (*raw)
            .reenter
            .store(stream.as_ptr() as usize, Ordering::Release);
        assert_eq!(call(&stream, 10, &[audio.as_ptr() as u64]), S_OK);
        assert_eq!((*raw).status.load(Ordering::Acquire), MF_E_NOTACCEPTING);
        event(&stream, ME_STREAM_SINK_REQUEST_SAMPLE);
        assert_eq!(call(&stream, 11, &[4, 0, 0]), E_INVALIDARG);
        let mut context = [0xabu8; 26];
        let pv = context.as_mut_ptr().add(1).cast::<[u64; 3]>();
        let expected = [21u64, 0xcef8_6621_1020_3344, 0];
        pv.write_unaligned(expected);
        assert_eq!(call(&stream, 11, &[0, 0, pv as u64]), S_OK);
        pv.write_unaligned([0; 3]);
        let marker = event(&stream, ME_STREAM_SINK_MARKER);
        assert_eq!(call(&marker, 36, &[pv as u64]), S_OK);
        assert_eq!(pv.read_unaligned(), expected);
        assert_eq!((context[0], context[25]), (0xab, 0xab));
        let mut none: *mut c_void = null_mut();
        assert_eq!(
            call(&stream, 3, &[1, addr_of_mut!(none) as u64]),
            MF_E_NO_EVENTS_AVAILABLE
        );
        assert_eq!(call(&stream, 12, &[]), S_OK);
        assert_eq!((*raw).flushes.load(Ordering::Acquire), 1);
        assert_eq!(call(&sink, 12, &[0, 0]), S_OK);
        assert_eq!((*raw).flushes.load(Ordering::Acquire), 2);
        let (data, position) = (*raw).inner.lock().unwrap().clone();
        assert_eq!(position, data.len());
        assert_eq!(&data[..9], &[0xa1; 9]);
        let riff = &data[9..];
        assert_eq!(&riff[..8], b"RIFF\x4e\0\0\0");
        assert_eq!(&riff[74..], b"data\x03\0\0\0\x7f\xa0\x33\0");
        assert_eq!(
            call(&stream, 10, &[audio.as_ptr() as u64]),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(call(&sink, 12, &[0, 0]), MF_E_INVALIDREQUEST);
        assert_eq!(call(&sink, 13, &[bytes.as_ptr() as u64]), E_INVALIDARG);
        assert_eq!(call(&sink, 11, &[]), S_OK);
        assert_eq!(call(&stream, 12, &[]), MF_E_SHUTDOWN);
        assert_eq!(call(&stream, 11, &[0, 0, 0]), MF_E_SHUTDOWN);
    }
}

#[test]
fn fixed_type_is_immutable_and_float_sample_count_is_in_frames() {
    unsafe {
        let raw = make_test_bs();
        let bytes = ComPtr::from_raw(raw.cast()).unwrap();
        let mt = media(&MF_AUDIO_FORMAT_FLOAT, 2, 32);
        let (sink, stream) = archive(&bytes, &mt);
        let handler = receive_com(|out| call(&stream, 9, &[out as u64])).unwrap();
        let current = receive_com(|out| call(&handler, 7, &[out as u64])).unwrap();
        assert_eq!(call(&handler, 6, &[current.as_ptr() as u64]), S_OK);
        assert_eq!(
            call(
                &current,
                21,
                &[&MF_MT_AUDIO_NUM_CHANNELS as *const _ as u64, 1]
            ),
            S_OK
        );
        let mut closest = 1usize as *mut c_void;
        assert_eq!(
            call(
                &handler,
                3,
                &[current.as_ptr() as u64, addr_of_mut!(closest) as u64]
            ),
            MF_E_INVALIDMEDIATYPE
        );
        assert!(closest.is_null());
        let other = media(&MF_AUDIO_FORMAT_PCM, 2, 32);
        assert_eq!(
            call(&handler, 6, &[other.as_ptr() as u64]),
            MF_E_INVALIDMEDIATYPE
        );
        assert_eq!(call(&handler, 3, &[mt.as_ptr() as u64, 0]), S_OK);
        let short = sample(&[1; 4]);
        assert_eq!(
            call(&stream, 10, &[short.as_ptr() as u64]),
            MF_E_INVALID_STREAM_DATA
        );
        assert!((*raw).inner.lock().unwrap().0.is_empty());
        let audio = sample(&[0; 24]);
        assert_eq!(call(&stream, 10, &[audio.as_ptr() as u64]), S_OK);
        assert_eq!(call(&sink, 12, &[0, 0]), S_OK);
        let data = (*raw).inner.lock().unwrap().0.clone();
        assert_eq!(&data[74..94], b"fact\x04\0\0\0\x03\0\0\0data\x18\0\0\0");
        assert_eq!(call(&sink, 11, &[]), S_OK);
        assert_eq!(
            call(&handler, 3, &[mt.as_ptr() as u64, 0]),
            MF_E_STREAMSINK_REMOVED
        );
    }
}

#[test]
fn multichannel_header_and_unsupported_or_stalled_output() {
    unsafe {
        let mt = media(&MF_AUDIO_FORMAT_PCM, 6, 24);
        assert_eq!(
            call(
                &mt,
                21,
                &[&MF_MT_AUDIO_CHANNEL_MASK as *const _ as u64, 0x3f]
            ),
            S_OK
        );
        assert_eq!(
            call(
                &mt,
                21,
                &[&MF_MT_AUDIO_VALID_BITS_PER_SAMPLE as *const _ as u64, 20]
            ),
            S_OK
        );
        let raw = make_test_bs();
        (*raw).caps = 2;
        let bytes = ComPtr::from_raw(raw.cast()).unwrap();
        let mut out = 1usize as *mut c_void;
        assert_eq!(
            MFCreateWAVEMediaSink(bytes.as_ptr(), mt.as_ptr(), &mut out),
            MF_E_BYTESTREAM_NOT_SEEKABLE
        );
        assert!(out.is_null());
        (*raw).caps = 7;
        let compressed = media(&MF_AUDIO_FORMAT_AAC, 2, 16);
        assert_eq!(
            MFCreateWAVEMediaSink(bytes.as_ptr(), compressed.as_ptr(), &mut out),
            MF_E_INVALIDMEDIATYPE
        );
        let overflow = media(&MF_AUDIO_FORMAT_PCM, 0x1_0001, 16);
        assert_eq!(
            MFCreateWAVEMediaSink(bytes.as_ptr(), overflow.as_ptr(), &mut out),
            MF_E_INVALIDMEDIATYPE
        );
        let (sink, _) = archive(&bytes, &mt);
        assert_eq!(call(&sink, 12, &[0, 0]), S_OK);
        let data = (*raw).inner.lock().unwrap().0.clone();
        assert_eq!(&data[52..60], b"\x28\0\0\0\xfe\xff\x06\0");
        assert_eq!(&data[72..80], b"\x16\0\x14\0\x3f\0\0\0");
        assert_eq!(&data[96..], b"data\0\0\0\0");
        assert_eq!(call(&sink, 11, &[]), S_OK);
        (*raw).limit = 0;
        let (sink, ss) = archive(&bytes, &mt);
        let audio = sample(&[1; 18]);
        let fault = 0x8003_001du32 as HRESULT;
        assert_eq!(call(&ss, 10, &[audio.as_ptr() as u64]), fault);
        (*raw).limit = u32::MAX;
        assert_eq!(call(&sink, 12, &[0, 0]), fault);
        assert_eq!((*raw).inner.lock().unwrap().0, data);
        assert_eq!(call(&sink, 11, &[]), S_OK);
    }
}

// A clock that rejects the subscription and attempts to detach the active
// clock from inside AddClockStateSink. No lock can span a caller's method.
#[repr(C)]
struct RejectClock {
    table: *const usize,
    references: AtomicU32,
    owner: *mut c_void,
    source: *mut c_void,
    nested: AtomicI32,
}

unsafe extern "win64" fn retain_clock(this: *const RejectClock) -> u32 {
    (*this).references.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn release_clock(this: *const RejectClock) -> u32 {
    (*this).references.fetch_sub(1, Ordering::AcqRel) - 1
}
unsafe extern "win64" fn get_source(this: *const RejectClock, out: *mut *mut c_void) -> HRESULT {
    com_call_add_ref((*this).source);
    out.write_unaligned((*this).source);
    S_OK
}
unsafe extern "win64" fn reject_listener(
    this: *const RejectClock,
    _listener: *mut c_void,
) -> HRESULT {
    let hr = com_call_slot((*this).owner, 9, 0, 0, 0);
    (*this).nested.store(hr, Ordering::Release);
    E_FAIL
}

unsafe fn set_rate(observer: &ComPtr, rate: f32) -> HRESULT {
    let method = observer
        .as_ptr()
        .cast::<*const usize>()
        .read_unaligned()
        .add(7)
        .read_unaligned();
    #[cfg(target_arch = "aarch64")]
    {
        crate::call_guest8_xmm(
            method,
            observer.as_usize() as u64,
            123,
            0xdead,
            0,
            0,
            0,
            0,
            0,
            [0, 0, u128::from(rate.to_bits()), 0],
        )
        .0 as HRESULT
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let callback: unsafe extern "win64" fn(*mut c_void, i64, f32) -> HRESULT =
            std::mem::transmute(method);
        callback(observer.as_ptr(), 123, rate)
    }
}

#[test]
fn archive_sinks_keep_previous_clock_on_failed_subscription_and_notify_rate_once() {
    use crate::misc::mf::{MFCreatePresentationClock, tests::TestPlatform};
    use crate::misc::mferror::MF_E_CLOCK_NO_TIME_SOURCE;
    use crate::misc::mfplat::MFCreateSystemTimeSource;
    let _platform = TestPlatform::start();
    unsafe {
        let mut slots = [0usize; 13];
        slots[1] = retain_clock as *const () as usize;
        slots[2] = release_clock as *const () as usize;
        slots[9] = get_source as *const () as usize;
        slots[11] = reject_listener as *const () as usize;
        let table = register_vtable(slots);
        for asf in [false, true] {
            let bytes = ComPtr::from_raw(make_test_bs().cast()).unwrap();
            let mt = media(&MF_AUDIO_FORMAT_PCM, 2, 16);
            use crate::misc::mfplat::format_helpers::{
                MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BLOCK_ALIGNMENT,
            };
            for (key, value) in [
                (&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4),
                (&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192_000),
            ] {
                assert_eq!(call(&mt, 21, &[key as *const _ as u64, value]), S_OK);
            }
            let (sink, stream) = if asf {
                let owner =
                    receive_com(|out| mfasfsrcsnk::MFCreateASFMediaSink(bytes.as_ptr(), out))
                        .unwrap();
                let ss = receive_com(|out| call(&owner, 4, &[1, mt.as_usize() as u64, out as u64]))
                    .unwrap();
                (owner, ss)
            } else {
                archive(&bytes, &mt)
            };
            let observer = sink.query_interface(&IID_IMFClockStateSink).unwrap();
            let clock = receive_com(|out| MFCreatePresentationClock(out)).unwrap();
            let clock_ptr = clock.as_usize() as u64;
            let get = || receive_com(|out| call(&sink, 10, &[out as u64]));
            assert_eq!(get().err(), Some(MF_E_NO_CLOCK));
            assert_eq!(call(&sink, 9, &[clock_ptr]), MF_E_CLOCK_NO_TIME_SOURCE);
            assert_eq!(get().err(), Some(MF_E_NO_CLOCK));
            let source = receive_com(|out| MFCreateSystemTimeSource(out)).unwrap();
            assert_eq!(call(&clock, 8, &[source.as_usize() as u64]), S_OK);
            assert_eq!(call(&sink, 9, &[clock_ptr]), S_OK);
            assert_eq!(call(&sink, 9, &[clock_ptr]), S_OK);
            let reject = RejectClock {
                table: table.as_ptr(),
                references: AtomicU32::new(1),
                owner: sink.as_ptr(),
                source: source.as_ptr(),
                nested: AtomicI32::new(S_OK),
            };
            assert_eq!(call(&sink, 9, &[&reject as *const _ as u64]), E_FAIL);
            assert_eq!(reject.nested.load(Ordering::Acquire), MF_E_INVALIDREQUEST);
            assert_eq!(reject.references.load(Ordering::Acquire), 1);
            assert_eq!(get().unwrap().as_ptr(), clock.as_ptr());
            assert_eq!(set_rate(&observer, f32::NAN), E_INVALIDARG);
            assert_eq!(set_rate(&observer, 1.25), S_OK);
            let changed = event(&stream, sink_io::RATE_CHANGED);
            let mut pv = [u64::MAX; 3];
            assert_eq!(call(&changed, 36, &[pv.as_mut_ptr() as u64]), S_OK);
            assert_eq!(pv[0] as u16, 0);
            let mut none: *mut c_void = null_mut();
            assert_eq!(
                call(&stream, 3, &[1, addr_of_mut!(none) as u64]),
                MF_E_NO_EVENTS_AVAILABLE
            );
            assert_eq!(call(&sink, 9, &[0]), S_OK);
            assert_eq!(get().err(), Some(MF_E_NO_CLOCK));
            assert_eq!(call(&sink, 11, &[]), S_OK);
            assert_eq!(set_rate(&observer, 1.0), MF_E_SHUTDOWN);
        }
    }
}
