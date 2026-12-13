//! Compressed source tests. Exercise the reader and file resolver through
//! their public interfaces without starting a decoder or rendering audio.

mod writer;

use super::*;
use crate::misc::mfreadwrite::{
    MFAudioFormat_AAC, MFSampleExtension_CleanPoint, MF_MT_AAC_PAYLOAD_TYPE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
};
use crate::misc::mp3dmod::MEDIASUBTYPE_MP3;

const AAC: [u8; 13] = [
    0xff, 0xf1, 0x4c, 0x80, 0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c,
];

fn mp3_frame(bitrate: u8, padded: bool, size: usize) -> Vec<u8> {
    let mut packet = vec![0; size];
    packet[..4].copy_from_slice(&[0xff, 0xfb, bitrate << 4 | u8::from(padded) << 1, 0]);
    packet
}

unsafe fn u32_attr(object: &ComPtr, key: &Guid) -> u32 {
    let mut value = u32::MAX;
    let hr = com_call_slot(
        object.as_ptr(),
        7,
        key as *const _ as u64,
        &mut value as *mut u32 as u64,
        0,
    );
    assert_eq!(hr, S_OK);
    value
}

unsafe fn open(bytes: &[u8]) -> ComPtr {
    let stream = byte_stream(bytes);
    receive_com(|out| MFCreateSourceReaderFromByteStream(stream.as_ptr(), null_mut(), out)).unwrap()
}

unsafe fn seek(reader: &ComPtr, time: i64) {
    let mut value = [0u8; 24];
    value[0] = 20; // VT_I8
    value[8..16].copy_from_slice(&time.to_le_bytes());
    assert_eq!(
        com_call_slot(
            reader.as_ptr(),
            8,
            &Guid::ZERO as *const _ as u64,
            value.as_ptr() as u64,
            0
        ),
        S_OK
    );
}

#[test]
fn compressed_reader_uses_frame_boundaries_vbr_sizes_and_exact_times_after_seek() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let mp3 = [
            mp3_frame(9, false, 417),
            mp3_frame(10, false, 522),
            mp3_frame(9, true, 418),
        ];
        let aac = [AAC.to_vec(), AAC.to_vec(), AAC.to_vec()];
        for (packets, subtype, rate, samples) in [
            (mp3.as_slice(), MEDIASUBTYPE_MP3, 44_100u32, 1152i64),
            (aac.as_slice(), MFAudioFormat_AAC, 48_000u32, 1024i64),
        ] {
            let mut file = b"ID3\x04\x00\x00\x00\x00\x00\x03abc".to_vec();
            if subtype == MEDIASUBTYPE_MP3 {
                let mut info = mp3_frame(9, false, 417);
                info[36..40].copy_from_slice(b"Xing");
                info[43] = 1;
                info[47] = 3;
                file.extend_from_slice(&info);
            }
            for packet in packets {
                file.extend_from_slice(packet);
            }
            if subtype == MEDIASUBTYPE_MP3 {
                file.extend_from_slice(b"TAG");
                file.extend_from_slice(&[0; 125]);
            }
            let reader = open(&file);
            let mt = receive_com(|p| com_call_slot(reader.as_ptr(), 5, 0, 0, p as u64)).unwrap();
            assert_eq!(
                crate::misc::mf::compressed_audio::subtype(mt.as_ptr()),
                Ok(subtype)
            );
            assert_eq!(u32_attr(&mt, &MF_MT_AUDIO_NUM_CHANNELS), 2);
            assert_eq!(u32_attr(&mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND), rate);
            if subtype == MFAudioFormat_AAC {
                assert_eq!(u32_attr(&mt, &MF_MT_AAC_PAYLOAD_TYPE), 1);
            }
            let ticks = |n: i64| n * samples * 10_000_000 / i64::from(rate);
            for (i, packet) in packets.iter().enumerate() {
                let i = i as i64;
                let (flags, time, sample) = read(&reader);
                assert_eq!((flags, time), (0, ticks(i)));
                let sample = sample.unwrap();
                assert_eq!(u32_attr(&sample, &MFSampleExtension_CleanPoint), 1);
                verify_sample(sample, packet, ticks(i + 1) - ticks(i));
            }
            let (flags, _, sample) = read(&reader);
            assert_eq!(flags, source_reader::MF_SOURCE_READERF_ENDOFSTREAM);
            assert!(sample.is_none());
            seek(&reader, ticks(2) - 1);
            let (flags, time, sample) = read(&reader);
            assert_eq!((flags, time), (0, ticks(1)));
            verify_sample(sample.unwrap(), &packets[1], ticks(2) - ticks(1));
            seek(&reader, ticks(3));
            assert_eq!(
                read(&reader).0,
                source_reader::MF_SOURCE_READERF_ENDOFSTREAM
            );
        }
    }
}

#[test]
fn mp3_seek_avoids_dependent_reservoir_packets() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let first = mp3_frame(9, false, 417);
        let mut dependent = first.clone();
        dependent[5] = 0x80; // main_data_begin = 1
        let reader = open(&[first.clone(), dependent].concat());
        let _ = read(&reader);
        let (_, time, sample) = read(&reader);
        assert_eq!(u32_attr(&sample.unwrap(), &MFSampleExtension_CleanPoint), 0);
        seek(&reader, time);
        let (_, start, sample) = read(&reader);
        assert_eq!(start, 0);
        verify_sample(sample.unwrap(), &first, time);
    }
}

#[test]
fn malformed_or_unsupported_compressed_sources_leave_the_stream_untouched() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let mut multi = AAC;
        multi[6] |= 1;
        let mut changed = AAC;
        changed[2] = 0x50; // 44.1 kHz
        let unsupported = MF_E_UNSUPPORTED_BYTESTREAM_TYPE;
        let invalid = MF_E_INVALID_FILE_FORMAT;
        for (bytes, expected) in [
            (mp3_frame(9, false, 416), invalid),
            (AAC[..12].to_vec(), invalid),
            (b"ID3\x04\x00\x00\x80\x00\x00\x03abc".to_vec(), invalid),
            (b"ID3\x04\x00\x00\x7f\x7f\x7f\x7fabc".to_vec(), invalid),
            (multi.to_vec(), unsupported),
            ([AAC, changed].concat(), unsupported),
        ] {
            let stream = byte_stream(&bytes);
            assert_eq!(com_call_slot(stream.as_ptr(), 7, 2, 0, 0), S_OK);
            let mut out = stream.as_ptr();
            assert_eq!(
                MFCreateSourceReaderFromByteStream(stream.as_ptr(), null_mut(), &mut out),
                expected
            );
            assert!(out.is_null());
            let mut current = 0u64;
            assert_eq!(
                com_call_slot(stream.as_ptr(), 6, &mut current as *mut u64 as u64, 0, 0),
                S_OK
            );
            assert_eq!(current, 2);
        }
    }
}
