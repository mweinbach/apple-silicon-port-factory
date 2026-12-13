//! Round trip real AVC and AAC access units through the public media sink,
//! source resolver, byte stream plugin, and source reader.

use super::*;
use crate::misc::mfplat::{MFCreateMemoryBuffer, MFCreateSample};
use crate::misc::mfreadwrite::{
    MFAudioFormat_AAC, MFCreateSourceReaderFromMediaSource, MFMediaType_Video, MFVideoFormat_H264,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MPEG_SEQUENCE_HEADER,
};

// One 16x16 black H.264 Baseline frame, with SPS, PPS and IDR NAL units.
const FRAME: &[u8] = &[
    0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x1e, 0xc0, 0x44, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xca,
    0x3c, 0x48, 0x99, 0x20, 0, 0, 0, 1, 0x68, 0xcb, 0x83, 0xcb, 0x20, 0, 0, 0, 1, 0x65, 0x88, 0x84,
    0x04, 0xbc, 0x98, 0xa0, 0, 0x38, 0xa3, 0x80,
];
const AAC: &[u8] = &[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];

unsafe fn media_type(major: Guid, subtype: Guid, slot: usize, attrs: [(Guid, u64); 2]) -> ComPtr {
    let mt = receive_com(|p| MFCreateMediaType(p)).unwrap();
    for (key, value) in [(MF_MT_MAJOR_TYPE, major), (MF_MT_SUBTYPE, subtype)] {
        assert_eq!(
            com_call_slot(
                mt.as_ptr(),
                24,
                &key as *const _ as u64,
                &value as *const _ as u64,
                0
            ),
            S_OK
        );
    }
    for (key, value) in attrs {
        assert_eq!(
            com_call_slot(mt.as_ptr(), slot, &key as *const _ as u64, value, 0),
            S_OK
        );
    }
    mt
}

unsafe fn write(stream: &ComPtr, bytes: &[u8], time: u64, duration: u64) {
    let sample = receive_com(|out| MFCreateSample(out)).unwrap();
    let buf = receive_com(|out| MFCreateMemoryBuffer(bytes.len() as u32, out)).unwrap();
    let mut data = null_mut::<u8>();
    assert_eq!(
        com_call_slot(buf.as_ptr(), 3, &mut data as *mut _ as u64, 0, 0),
        S_OK
    );
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
    assert_eq!(
        com_call_slot(buf.as_ptr(), 6, bytes.len() as u64, 0, 0),
        S_OK
    );
    assert_eq!(
        com_call_slot(sample.as_ptr(), 42, buf.as_usize() as u64, 0, 0),
        S_OK
    );
    assert_eq!(com_call_slot(sample.as_ptr(), 36, time, 0, 0), S_OK);
    assert_eq!(com_call_slot(sample.as_ptr(), 38, duration, 0, 0), S_OK);
    assert_eq!(
        com_call_slot(stream.as_ptr(), 10, sample.as_usize() as u64, 0, 0),
        S_OK
    );
}

unsafe fn movie(fragmented: bool) -> Vec<u8> {
    let stream = byte_stream(&[]);
    let video = media_type(
        MFMediaType_Video,
        MFVideoFormat_H264,
        22,
        [
            (MF_MT_FRAME_SIZE, (16 << 32) | 16),
            (MF_MT_FRAME_RATE, (25 << 32) | 1),
        ],
    );
    let audio = media_type(
        MFMediaType_Audio,
        MFAudioFormat_AAC,
        21,
        [
            (MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000),
            (MF_MT_AUDIO_NUM_CHANNELS, 2),
        ],
    );
    let create = if fragmented {
        mp4::MFCreateFMPEG4MediaSink
    } else {
        mp4::MFCreateMPEG4MediaSink
    };
    let sink =
        receive_com(|out| create(stream.as_ptr(), video.as_ptr(), audio.as_ptr(), out)).unwrap();
    let video = receive_com(|out| com_call_slot(sink.as_ptr(), 7, 0, out as u64, 0)).unwrap();
    let audio = receive_com(|out| com_call_slot(sink.as_ptr(), 7, 1, out as u64, 0)).unwrap();
    for i in 0..3 {
        write(&video, FRAME, i * 400000, 400000);
        write(&audio, AAC, i * 213333, 213333);
    }
    assert_eq!(com_call_slot(sink.as_ptr(), 12, 0, 0, 0), S_OK);
    let mut length = 0u64;
    assert_eq!(
        com_call_slot(stream.as_ptr(), 4, &mut length as *mut _ as u64, 0, 0),
        S_OK
    );
    assert!(length > 0);
    let mut bytes = vec![0u8; length as usize];
    assert_eq!(com_call_slot(stream.as_ptr(), 7, 0, 0, 0), S_OK);
    let mut actual = 0u32;
    assert_eq!(
        com_call_slot(
            stream.as_ptr(),
            9,
            bytes.as_mut_ptr() as u64,
            length,
            &mut actual as *mut _ as u64
        ),
        S_OK
    );
    assert_eq!(u64::from(actual), length);
    assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
    bytes
}

unsafe fn read_track(reader: &ComPtr, index: u32) -> (u32, i64, Option<ComPtr>) {
    let mut flags = u32::MAX;
    let mut actual = u32::MAX;
    let mut time = -1i64;
    let mut out = null_mut::<c_void>();
    let result = com_call_slot_raw(
        reader.as_ptr(),
        9,
        &[
            index as u64,
            0,
            &mut actual as *mut _ as u64,
            &mut flags as *mut _ as u64,
            &mut time as *mut _ as u64,
            &mut out as *mut _ as u64,
        ],
    );
    assert_eq!(result.map(|v| v as HRESULT), Some(S_OK));
    assert_eq!(actual, index);
    (flags, time, ComPtr::from_raw(out))
}

unsafe fn verify(movie: &[u8], direct_plugin: bool) {
    let reader = if direct_plugin {
        let source = direct::resolve(&mp4::CLSID_MPEG4ByteStreamHandlerPlugin, movie).unwrap();
        receive_com(|p| MFCreateSourceReaderFromMediaSource(source.as_ptr(), null_mut(), p))
            .unwrap()
    } else {
        let bs = byte_stream(movie);
        receive_com(|p| MFCreateSourceReaderFromByteStream(bs.as_ptr(), null_mut(), p)).unwrap()
    };
    for (index, subtype) in [MFVideoFormat_H264, MFAudioFormat_AAC].iter().enumerate() {
        let mt =
            receive_com(|p| com_call_slot(reader.as_ptr(), 5, index as u64, 0, p as u64)).unwrap();
        assert_eq!(
            crate::misc::mf::compressed_audio::subtype(mt.as_ptr()),
            Ok(*subtype)
        );
        if index == 0 {
            let mut header = [0u8; 35];
            let mut size = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    mt.as_ptr(),
                    15,
                    &[
                        &MF_MT_MPEG_SEQUENCE_HEADER as *const _ as u64,
                        header.as_mut_ptr() as u64,
                        header.len() as u64,
                        &mut size as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u64)
            );
            assert_eq!(size, 35);
            assert_eq!(header.as_slice(), &FRAME[..35]);
        }
    }
    let eos = source_reader::MF_SOURCE_READERF_ENDOFSTREAM;
    for i in 0..3 {
        let (flags, time, sample) = read_track(&reader, 1);
        assert_eq!((flags, time), (0, i * 1024 * 10_000_000 / 48000));
        verify_sample(
            sample.unwrap(),
            AAC,
            (i + 1) * 1024 * 10_000_000 / 48000 - time,
        );
    }
    assert_eq!(read_track(&reader, 1).0, eos);
    // The audio track ending must not prevent the longer video stream
    // from delivering all its samples through the same presentation.
    for i in 0..3 {
        let (flags, time, sample) = read_track(&reader, 0);
        assert_eq!((flags, time), (0, i * 400000));
        verify_sample(sample.unwrap(), FRAME, 400000);
    }
    assert_eq!(read_track(&reader, 0).0, eos);
    let mut seek = [0u8; 24];
    seek[0] = 20;
    seek[8..16].copy_from_slice(&420_000i64.to_le_bytes());
    assert_eq!(
        com_call_slot(
            reader.as_ptr(),
            8,
            &Guid::ZERO as *const _ as u64,
            seek.as_ptr() as u64,
            0
        ),
        S_OK
    );
    assert_eq!(read_track(&reader, 0).1, 400_000);
    assert_eq!(read_track(&reader, 1).1, 213_333);
}

#[test]
fn mp4_and_fragmented_readers_preserve_tracks_payloads_seeking_and_eos() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        verify(&movie(false), false);
        verify(&movie(true), true);
    }
}

#[test]
fn invalid_box_sizes_chunk_offsets_and_packet_counts_fail_before_media_reads() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let bytes = movie(false);
        let find = |name: &[u8; 4]| bytes.windows(4).position(|v| v == name).unwrap();
        for (offset, value) in [
            (0, 7),
            (find(b"stco") + 12, 1),
            (find(b"stsz") + 12, u32::MAX),
            (find(b"stts") + 12, 0),
            (find(b"dref") + 8, 0),
        ] {
            let mut malformed = bytes.clone();
            malformed[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
            let stream = byte_stream(&malformed);
            let mut out = stream.as_ptr();
            assert_eq!(
                MFCreateSourceReaderFromByteStream(stream.as_ptr(), null_mut(), &mut out),
                MF_E_INVALID_FILE_FORMAT
            );
            assert!(out.is_null());
        }
        let class = &mp4::CLSID_MPEG4ByteStreamHandlerPlugin;
        let mut external = bytes.clone();
        external[find(b"url ") + 7] = 0;
        assert_eq!(
            direct::resolve(class, &external).err(),
            Some(MF_E_UNSUPPORTED_BYTESTREAM_TYPE)
        );
        assert_eq!(
            direct::resolve(class, &wave()).err(),
            Some(MF_E_UNSUPPORTED_BYTESTREAM_TYPE)
        );
    }
}
