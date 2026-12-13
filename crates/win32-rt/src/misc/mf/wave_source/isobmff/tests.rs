//! QuickTime PCM uses one ISO sample per interleaved frame. Keep track of
//! chunk discontinuities while batching frames for IMFMediaStream delivery.

use super::*;

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn atom(kind: &Kind, data: &[u8]) -> Vec<u8> {
    let size = (data.len() as u32 + 8).to_be_bytes();
    [&size[..], &kind[..], data].concat()
}

fn description(enda: u16) -> Vec<u8> {
    let wave = atom(
        b"wave",
        &[atom(b"frma", b"in24"), atom(b"enda", &enda.to_be_bytes())].concat(),
    );
    let mut entry = words(&[
        0,
        1, // reserved and data_reference_index
        0x10000,
        0, // version 1, revision, vendor
        0x20010,
        0,
        48_000 << 16, // stereo, legacy 16-bit field, 48 kHz
        1,
        3,
        6,
        2, // one 24-bit frame in each packet
    ]);
    entry.extend(wave);
    [words(&[0, 1]), atom(b"in24", &entry)].concat()
}

#[test]
fn uncompressed_audio_checks_width_byte_order_and_frame_boundaries() {
    for (enda, expected) in [(0, 3), (1, 0)] {
        let codec = read_description(&description(enda), false).unwrap();
        let Codec::Audio {
            format,
            swap,
            block,
        } = codec
        else {
            panic!("expected PCM");
        };
        assert_eq!(format[0], 1);
        assert_eq!(format[14], 24);
        assert_eq!(swap, expected);
        assert_eq!(block, Some(6));
    }
    assert_eq!(
        read_description(&description(2), false).err(),
        Some(INVALID)
    );
}

#[test]
fn constant_pcm_frames_can_be_batched_without_crossing_chunk_boundaries() {
    let bytes = [
        atom(b"stsz", &words(&[0, 6, 2052])),
        atom(b"stts", &words(&[0, 1, 2052, 1])),
        atom(b"stsc", &words(&[0, 2, 1, 2051, 1, 2, 1, 1])),
        atom(b"stco", &words(&[0, 2, 100, 18_000])),
    ]
    .concat();
    let mut track = Track {
        id: 1,
        codec: read_description(&description(1), false).unwrap(),
        samples: Vec::new(),
        scale: 48_000,
        edit: None,
        decode_shift: 0,
        next_dts: 0,
        frame_rate: None,
        avg_bitrate: 0,
    };
    let mut budget = Budget { remaining: 4 };
    track
        .read_table(&Boxes::parse(&bytes).unwrap(), &mut budget)
        .unwrap();
    assert_eq!(budget.remaining, 0);
    assert_eq!(track.next_dts, 2052);
    let actual = track
        .samples
        .iter()
        .map(|s| (s.offset, s.size, s.pts))
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            (100, 6144, 0),
            (6244, 6144, 1024),
            (12_388, 18, 2048),
            (18_000, 6, 2051)
        ]
    );
    assert_eq!(track.append(18_006, 5, 1, 0, true), Err(INVALID));
    track.finish(&[100..12_406, 18_000..18_006]).unwrap();
    let last = track.samples.last().unwrap();
    assert_eq!(last.pts + last.duration, 427_500);
}
