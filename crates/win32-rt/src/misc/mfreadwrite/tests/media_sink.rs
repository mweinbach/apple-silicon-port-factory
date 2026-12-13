//! Round trips through the real sink writer, compressed and WAVE sinks.

use super::*;
use crate::com::ComPtr;
use crate::misc::mf::{
    receive_com,
    source_reader::{IID_IMFTransform, MFT_CATEGORY_AUDIO_EFFECT},
    tests::TestPlatform,
    IID_IMFMediaSink, IID_IMFStreamSink, MFCreateAC3MediaSink,
};
use crate::misc::mfplat::{
    MFCreateMFByteStreamOnStream, MF_E_INVALIDMEDIATYPE, MF_E_STREAMSINKS_FIXED,
};
use crate::misc::mfreadwrite::MFCreateSinkWriterFromMediaSink;
use crate::misc::mfsrcsnk::MFCreateWAVEMediaSink;
use crate::misc::ole32::memory_stream;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

type Object = *mut c_void;

unsafe fn stats(writer: &ComPtr, index: u32) -> MfSinkWriterStatistics {
    let mut bytes = [0u8; 114];
    let out = bytes.as_mut_ptr().add(1).cast::<MfSinkWriterStatistics>();
    assert_eq!(
        com_call_slot(writer.as_ptr(), 13, index as u64, out as u64, 0),
        E_INVALIDARG
    );
    out.cast::<u32>().write_unaligned(112);
    assert_eq!(
        com_call_slot(writer.as_ptr(), 13, index as u64, out as u64, 0),
        S_OK
    );
    assert_eq!([bytes[0], bytes[113]], [0, 0]);
    out.read_unaligned()
}

unsafe fn finish_sync(writer: &ComPtr) -> HRESULT {
    let retained = writer.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let result = com_call_slot(retained.as_ptr(), 11, 0, 0, 0);
        let _ = sender.send(result);
    });
    let hr = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("Finalize timed out");
    thread.join().unwrap();
    hr
}

#[test]
fn passthrough_sink_retains_caller_ownership_and_reports_real_statistics() {
    let _platform = TestPlatform::start();
    unsafe {
        type Factory = unsafe extern "win64" fn(Object, Object, *mut Object) -> HRESULT;
        let entry: Factory = MFCreateSinkWriterFromMediaSink;
        assert_eq!(
            crate::lookup("mfreadwrite.dll", "MFCreateSinkWriterFromMediaSink"),
            Some(entry as *const ())
        );
        let mut output = [0xffu8; 9];
        let out = output.as_mut_ptr().add(1).cast::<Object>();
        assert_eq!(entry(null_mut(), null_mut(), null_mut()), E_INVALIDARG);
        assert_eq!(entry(null_mut(), null_mut(), out), E_INVALIDARG);
        assert!(out.read_unaligned().is_null());
        let (bs, state, live) = MockByteStream::new(2, &[]);
        let mt = ComPtr::from_raw(make_audio_mt(
            &guid("e06d802c-db46-11cf-b4d1-00805f6cbbea"),
            48000,
            2,
            0,
            0,
        ))
        .unwrap();
        let sink = receive_com(|p| MFCreateAC3MediaSink(bs, mt.as_ptr(), p)).unwrap();
        com_call_release(bs);
        assert_eq!(entry(sink.as_ptr(), null_mut(), out), S_OK);
        let writer = ComPtr::from_raw(out.read_unaligned()).unwrap();
        assert_eq!(output[0], 0xff);
        assert_eq!(
            writer
                .query_interface(&IID_IMFSinkWriterEx)
                .unwrap()
                .as_ptr(),
            writer.as_ptr()
        );
        let ptr = writer.as_ptr();
        for (index, iid) in [
            (MF_SINK_WRITER_MEDIASINK, IID_IMFMediaSink),
            (0, IID_IMFStreamSink),
        ] {
            let service = receive_com(|p| {
                com_call_slot_raw(
                    ptr,
                    12,
                    &[
                        index as u64,
                        &Guid::ZERO as *const Guid as u64,
                        &iid as *const Guid as u64,
                        p as u64,
                    ],
                )
                .unwrap() as HRESULT
            })
            .unwrap();
            if index == MF_SINK_WRITER_MEDIASINK {
                assert_eq!(service.as_ptr(), sink.as_ptr());
            } else {
                let mut id = 0u32;
                assert_eq!(
                    com_call_slot(service.as_ptr(), 8, &mut id as *mut _ as u64, 0, 0),
                    S_OK
                );
                assert_eq!(id, 1);
            }
        }
        let mut index = 99u32;
        assert_eq!(
            com_call_slot(ptr, 3, mt.as_ptr() as u64, &mut index as *mut _ as u64, 0),
            MF_E_STREAMSINKS_FIXED
        );
        assert_eq!(index, 99);
        assert_eq!(
            com_call_slot(ptr, 4, 1, mt.as_ptr() as u64, 0),
            MF_E_INVALIDSTREAMNUMBER
        );
        assert_eq!(com_call_slot(ptr, 4, 0, mt.as_ptr() as u64, 0), S_OK);
        let bad = ComPtr::from_raw(make_video_mt(&MFVideoFormat_H264, 40, 32, 24, 0)).unwrap();
        assert_eq!(
            com_call_slot(ptr, 4, 0, bad.as_ptr() as u64, 0),
            MF_E_INVALIDMEDIATYPE
        );
        let pcm = ComPtr::from_raw(make_audio_mt(&MFAudioFormat_PCM, 48000, 2, 16, 0)).unwrap();
        assert_eq!(
            com_call_slot(ptr, 4, 0, pcm.as_ptr() as u64, 0),
            MF_E_TOPO_CODEC_NOT_FOUND
        );
        let bytes = [0x0bu8, 0x77, 0x90, 0x70];
        let packet = ComPtr::from_raw(make_sample_1d(&bytes, 23000, 11000, false)).unwrap();
        assert_eq!(
            com_call_slot(ptr, 6, 0, packet.as_ptr() as u64, 0),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(com_call_slot(ptr, 5, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(ptr, 5, 0, 0, 0), MF_E_INVALIDREQUEST);
        assert_eq!(com_call_slot(ptr, 8, 0, 0, 0), MF_E_INVALIDREQUEST);
        assert_eq!(com_call_slot(ptr, 6, 0, 0, 0), E_INVALIDARG);
        let empty = ComPtr::from_raw(make_sample_1d(&[], 0, 0, false)).unwrap();
        assert_eq!(
            com_call_slot(ptr, 6, 0, empty.as_ptr() as u64, 0),
            E_INVALIDARG
        );
        assert_eq!(com_call_slot(ptr, 6, 0, packet.as_ptr() as u64, 0), S_OK);
        assert_eq!(com_call_slot(ptr, 7, 0, 34000, 0), S_OK);
        assert_eq!(
            com_call_slot(ptr, 9, MF_SINK_WRITER_ALL_STREAMS as u64, 0, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(ptr, 10, MF_SINK_WRITER_ALL_STREAMS as u64, 0, 0),
            S_OK
        );
        let stream = stats(&writer, 0);
        assert_eq!(stream, stats(&writer, MF_SINK_WRITER_ALL_STREAMS));
        assert_eq!(stream.ll_last_timestamp_processed, 23000);
        assert_eq!(stream.qw_byte_count_processed, bytes.len() as u64);
        assert_eq!(stream.qw_num_samples_received, 1);
        assert_eq!(stream.qw_num_samples_processed, 1);
        assert_eq!(stream.qw_num_samples_encoded, 0);
        assert_eq!(stream.dw_byte_count_queued, 0);
        assert_eq!(stream.ll_last_stream_tick_received, 34000);
        assert_eq!(stream.qw_num_stream_ticks_received, 1);
        assert_eq!(finish_sync(&writer), S_OK);
        assert_eq!(com_call_slot(ptr, 11, 0, 0, 0), MF_E_INVALIDREQUEST);
        assert_eq!(
            com_call_slot(ptr, 6, 0, packet.as_ptr() as u64, 0),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(state.lock().unwrap().data.as_slice(), bytes);
        drop(writer);
        let mut count = 0u32;
        assert_eq!(
            com_call_slot(sink.as_ptr(), 6, &mut count as *mut _ as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, 1);
        assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
        drop(sink);
        // An event callback can still be unwinding after signaling Finalize.
        let deadline = Instant::now() + Duration::from_secs(5);
        while live.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(live.load(Ordering::Acquire), 0);
    }
}

#[test]
fn disabling_converters_rejects_pcm_conversion_but_keeps_native_input() {
    use crate::misc::mf::source_reader::{
        MF_E_TOPO_CODEC_NOT_FOUND, MF_READWRITE_DISABLE_CONVERTERS,
    };
    use crate::misc::mfplat::format_helpers::{
        MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    };
    use crate::misc::mfplat::MFCreateAttributes;

    let _platform = TestPlatform::start();
    unsafe {
        let inner = ComPtr::from_raw(memory_stream(&[])).unwrap();
        let bytes = receive_com(|p| MFCreateMFByteStreamOnStream(inner.as_ptr(), p)).unwrap();
        let output =
            ComPtr::from_raw(make_audio_mt(&MFAudioFormat_Float, 48_000, 1, 32, 0)).unwrap();
        let other = ComPtr::from_raw(make_audio_mt(&MFAudioFormat_PCM, 48_000, 1, 16, 0)).unwrap();
        let sink =
            receive_com(|p| MFCreateWAVEMediaSink(bytes.as_ptr(), output.as_ptr(), p)).unwrap();
        let attrs = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
        assert_eq!(
            com_call_slot(
                attrs.as_ptr(),
                21,
                &MF_READWRITE_DISABLE_CONVERTERS as *const _ as u64,
                1,
                0,
            ),
            S_OK
        );
        let writer =
            receive_com(|p| MFCreateSinkWriterFromMediaSink(sink.as_ptr(), attrs.as_ptr(), p))
                .unwrap();
        drop(attrs);
        assert_eq!(
            com_call_slot(writer.as_ptr(), 4, 0, other.as_usize() as u64, 0),
            MF_E_TOPO_CODEC_NOT_FOUND
        );
        assert_eq!(
            com_call_slot(writer.as_ptr(), 4, 0, output.as_usize() as u64, 0),
            S_OK
        );
        // WAVE derives these two fields from the channel count, width and
        // rate. Missing and zero mean the same thing. A conflicting block
        // size is an incompatible type even when the subtype matches.
        set_u32(output.as_ptr(), &MF_MT_AUDIO_BLOCK_ALIGNMENT, 0);
        set_u32(output.as_ptr(), &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 0);
        assert_eq!(
            com_call_slot(writer.as_ptr(), 4, 0, output.as_usize() as u64, 0),
            S_OK
        );
        set_u32(output.as_ptr(), &MF_MT_AUDIO_BLOCK_ALIGNMENT, 2);
        assert_eq!(
            com_call_slot(writer.as_ptr(), 4, 0, output.as_usize() as u64, 0),
            MF_E_TOPO_CODEC_NOT_FOUND
        );
        let changed =
            ComPtr::from_raw(make_audio_mt(&MFAudioFormat_Float, 44_100, 1, 32, 0)).unwrap();
        assert_eq!(
            com_call_slot(writer.as_ptr(), 4, 0, changed.as_usize() as u64, 0),
            MF_E_TOPO_CODEC_NOT_FOUND
        );
        drop(writer);
        assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
    }
}

#[test]
fn sink_writer_converts_pcm_to_float_and_finalizes_a_wave_stream() {
    let _platform = TestPlatform::start();
    unsafe {
        let inner = ComPtr::from_raw(memory_stream(&[])).unwrap();
        let bytes = receive_com(|p| MFCreateMFByteStreamOnStream(inner.as_ptr(), p)).unwrap();
        let output =
            ComPtr::from_raw(make_audio_mt(&MFAudioFormat_Float, 48_000, 1, 32, 0)).unwrap();
        let input = ComPtr::from_raw(make_audio_mt(&MFAudioFormat_PCM, 48_000, 1, 16, 0)).unwrap();
        let sink =
            receive_com(|p| MFCreateWAVEMediaSink(bytes.as_ptr(), output.as_ptr(), p)).unwrap();
        let writer =
            receive_com(|p| MFCreateSinkWriterFromMediaSink(sink.as_ptr(), null_mut(), p)).unwrap();
        let ptr = writer.as_ptr();
        let mut category = Guid::ZERO;
        let mut transform: Object = null_mut();
        let get_transform = |index: u32, cat: *mut Guid, out: *mut Object| {
            com_call_slot_raw(ptr, 14, &[0, index as u64, cat as u64, out as u64]).unwrap()
                as HRESULT
        };
        assert_eq!(
            get_transform(0, &mut category, &mut transform),
            MF_E_INVALIDINDEX
        );
        assert_eq!(com_call_slot(ptr, 4, 0, input.as_ptr() as u64, 0), S_OK);
        assert_eq!(get_transform(0, &mut category, &mut transform), S_OK);
        assert_eq!(category, MFT_CATEGORY_AUDIO_EFFECT);
        let convert = ComPtr::from_raw(transform).unwrap();
        assert!(convert.query_interface(&IID_IMFTransform).is_ok());
        assert_eq!(
            get_transform(1, &mut category, &mut transform),
            MF_E_INVALIDINDEX
        );
        assert!(transform.is_null());
        assert_eq!(com_call_slot(ptr, 5, 0, 0, 0), S_OK);
        let frames: Vec<_> = [-32768i16, 0, 16384, -8192]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let sample = ComPtr::from_raw(make_sample_1d(&frames, 22000, 833, false)).unwrap();
        assert_eq!(com_call_slot(ptr, 6, 0, sample.as_ptr() as u64, 0), S_OK);
        assert_eq!(finish_sync(&writer), S_OK);
        let counts = stats(&writer, 0);
        assert_eq!(counts.qw_byte_count_processed, 16);
        assert_eq!(counts.ll_last_timestamp_processed, 22000);
        let mut length = 0u64;
        assert_eq!(
            com_call_slot(bytes.as_ptr(), 4, &mut length as *mut _ as u64, 0, 0),
            S_OK
        );
        assert!(length >= 60 && length < 512);
        assert_eq!(com_call_slot(bytes.as_ptr(), 7, 0, 0, 0), S_OK);
        let mut payload = vec![0u8; length as usize];
        let mut got = 0u32;
        assert_eq!(
            com_call_slot(
                bytes.as_ptr(),
                9,
                payload.as_mut_ptr() as u64,
                length,
                &mut got as *mut _ as u64
            ),
            S_OK
        );
        assert_eq!(u64::from(got), length);
        assert_eq!(&payload[..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(payload[4..8].try_into().unwrap()) + 8,
            got
        );
        let expected: Vec<_> = [-1.0f32, 0.0, 0.5, -0.25]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(&payload[payload.len() - expected.len()..], &expected);
        drop(writer);
        assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
    }
}

#[test]
fn asynchronous_marker_returns_context_before_finalization() {
    let _platform = TestPlatform::start();
    unsafe {
        let (bs, state, _) = MockByteStream::new(2, &[]);
        let mt = ComPtr::from_raw(make_audio_mt(
            &guid("a7fb87af-2d02-42fb-a4d4-05cd93843bdd"),
            48000,
            2,
            0,
            0,
        ))
        .unwrap();
        let sink = receive_com(|p| MFCreateAC3MediaSink(bs, mt.as_ptr(), p)).unwrap();
        com_call_release(bs);
        let (callback, log, _) = MockCallback::new();
        let attrs = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
        set_unknown(attrs.as_ptr(), &MF_SINK_WRITER_ASYNC_CALLBACK, callback);
        com_call_release(callback);
        let writer =
            receive_com(|p| MFCreateSinkWriterFromMediaSink(sink.as_ptr(), attrs.as_ptr(), p))
                .unwrap();
        drop(attrs);
        log.lock().unwrap().writer_ptr = writer.as_usize();
        let bytes = [0x0b, 0x77, 0x02, 0x01];
        let packet = ComPtr::from_raw(make_sample_1d(&bytes, 0, 11000, false)).unwrap();
        assert_eq!(com_call_slot(writer.as_ptr(), 5, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(writer.as_ptr(), 6, 0, packet.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(com_call_slot(writer.as_ptr(), 8, 0, 0xabcde, 0), S_OK);
        assert_eq!(com_call_slot(writer.as_ptr(), 11, 0, 0, 0), S_OK);
        let deadline = Instant::now() + Duration::from_secs(5);
        while log.lock().unwrap().finalized_hr.is_none() {
            assert!(Instant::now() < deadline, "OnFinalize timed out");
            std::thread::yield_now();
        }
        let log = log.lock().unwrap();
        assert_eq!(log.markers, vec![(0, 0xabcde)]);
        assert_eq!(log.reentrant_stats_hr, Some(S_OK));
        assert!(!log.marker_after_finalize);
        assert_eq!(log.finalized_hr, Some(S_OK));
        assert_eq!(state.lock().unwrap().data, bytes);
        drop(log);
        drop(writer);
        assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
    }
}
