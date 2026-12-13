//! Exercise the public ASF COM tables on a caller-owned HGLOBAL. All bytes
//! and clocks stay in memory, including the broadcast sink's output.

mod headers;

use super::*;
use crate::com::ComPtr;
use crate::misc::mf::{tests::TestPlatform, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_REQUEST_SAMPLE};
use crate::misc::mferror::{MF_E_NO_SAMPLE_TIMESTAMP, MF_E_UNSUPPORTED_REPRESENTATION};
use crate::misc::mfplat::MFCreateMFByteStreamOnStream;
use crate::misc::ole32::CreateStreamOnHGlobal;
use std::ptr::{addr_of_mut, null_mut};

type Object = *mut c_void;

unsafe fn call(obj: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj.as_ptr(), slot, args).unwrap() as HRESULT
}

unsafe fn stream() -> ComPtr {
    let inner = receive_com(|out| CreateStreamOnHGlobal(null_mut(), TRUE, out)).unwrap();
    receive_com(|out| MFCreateMFByteStreamOnStream(inner.as_ptr(), out)).unwrap()
}

unsafe fn sink(bs: &ComPtr, streaming: bool) -> ComPtr {
    let name = if streaming {
        "MFCreateASFStreamingMediaSink"
    } else {
        "MFCreateASFMediaSink"
    };
    let make: unsafe extern "win64" fn(Object, *mut Object) -> HRESULT =
        std::mem::transmute(crate::lookup("mf.dll", name).unwrap());
    let result = receive_com(|out| make(bs.as_ptr(), out)).unwrap();
    let view = result.query_interface(&IID_IMFASFContentInfo).unwrap();
    assert_eq!(
        view.query_interface(&IID_IUnknown).unwrap().as_ptr(),
        result.as_ptr()
    );
    configure_pcm(view.as_ptr());
    result
}

unsafe fn read_all(bs: &ComPtr) -> Vec<u8> {
    let mut len = 0u64;
    let mut n = 0u32;
    assert_eq!(call(bs, 4, &[addr_of_mut!(len) as u64]), S_OK);
    assert_eq!(bs_set_pos(bs.as_ptr(), 0), S_OK);
    let mut bytes = vec![0u8; len as usize];
    assert_eq!(
        call(
            bs,
            9,
            &[bytes.as_mut_ptr() as u64, len, addr_of_mut!(n) as u64]
        ),
        S_OK
    );
    assert_eq!(u64::from(n), len);
    bytes
}

unsafe fn one_stream(sink: &ComPtr) -> ComPtr {
    receive_com(|out| call(sink, 8, &[1, out as u64])).unwrap()
}

pub(super) unsafe fn pcm_stream(payload: &[u8]) -> ComPtr {
    let bs = stream();
    let writer = sink(&bs, false);
    let track = one_stream(&writer);
    let sample = framing::sample(payload, 0).unwrap();
    assert_eq!(call(&sample, 38, &[(payload.len() * 625) as u64]), S_OK);
    assert_eq!(call(&track, 10, &[sample.as_usize() as u64]), S_OK);
    assert_eq!(call(&writer, 12, &[0, 0]), S_OK);
    assert_eq!(call(&writer, 11, &[]), S_OK);
    bs
}

unsafe fn event(track: &ComPtr, expected: u32) -> ComPtr {
    let event = receive_com(|out| call(track, 3, &[1, out as u64])).unwrap();
    let mut kind = 0u32;
    assert_eq!(call(&event, 33, &[addr_of_mut!(kind) as u64]), S_OK);
    assert_eq!(kind, expected);
    event
}

#[test]
fn file_and_streaming_sinks_emit_complete_packets_and_distinct_file_properties() {
    let _platform = TestPlatform::start();
    unsafe {
        for live in [false, true] {
            let bs = stream();
            let writer = sink(&bs, live);
            let track = one_stream(&writer);
            let payload: Vec<u8> = (0..4000).map(|i| (i * 19 + 7) as u8).collect();
            let sample = framing::sample(&payload, 0).unwrap();
            assert_eq!(call(&sample, 38, &[2_500_000]), S_OK);
            assert_eq!(call(&track, 10, &[sample.as_usize() as u64]), S_OK);
            event(&track, ME_STREAM_SINK_REQUEST_SAMPLE);
            let mut pv = [0u8; 24];
            pv[0] = 19; // VT_UI4
            pv[8] = 87;
            assert_eq!(call(&track, 11, &[0, 0, pv.as_ptr() as u64]), S_OK);
            let marker = event(&track, ME_STREAM_SINK_MARKER);
            let mut returned = [0u8; 24];
            assert_eq!(call(&marker, 36, &[returned.as_mut_ptr() as u64]), S_OK);
            assert_eq!(returned, pv);
            assert_eq!(call(&track, 12, &[]), S_OK);
            assert_eq!(call(&writer, 5, &[1]), MF_E_INVALIDREQUEST);
            let position = bs_get_pos(bs.as_ptr()).unwrap();
            assert_eq!(call(&writer, 12, &[0, 0]), S_OK);
            assert_eq!(call(&writer, 12, &[0, 0]), MF_E_INVALIDREQUEST);
            assert_eq!(bs_get_pos(bs.as_ptr()).unwrap(), position);
            assert_eq!(
                call(&track, 10, &[sample.as_usize() as u64]),
                MF_E_INVALIDREQUEST
            );
            let bytes = read_all(&bs);
            let parsed = parse_asf_header(&bytes).unwrap();
            let n = parsed.header_size as usize;
            assert_eq!(parsed.streams.len(), 1);
            assert_eq!(parsed.streams[0].type_specific_data, WAVE);
            assert_eq!(parsed.max_packet_size, 3200);
            assert_eq!(parsed.flags, if live { 1 } else { 2 });
            assert_eq!(parsed.file_size, if live { 0 } else { position });
            assert_eq!(parsed.data_packets_count, if live { 0 } else { 2 });
            assert_eq!(parsed.play_duration_100ns, if live { 0 } else { 2_500_000 });
            let view = writer.query_interface(&IID_IMFASFContentInfo).unwrap();
            let regenerated = receive_com(|out| MFCreateMemoryBuffer(4096, out)).unwrap();
            let mut generated = 0u32;
            assert_eq!(
                call(
                    &view,
                    5,
                    &[
                        regenerated.as_usize() as u64,
                        addr_of_mut!(generated) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(generated as usize, n + 50);
            assert_eq!(
                read_buffer_bytes(regenerated.as_ptr()).unwrap(),
                &bytes[..n + 50]
            );
            assert_eq!(
                &bytes[n..n + 16],
                &crate::misc::wmasf::ASF_DATA_OBJECT.to_bytes()
            );
            assert_eq!(&bytes[n + 24..n + 40], &parsed.file_id.to_bytes());
            assert_eq!(bytes.len(), n + 50 + 6400);
            let mut decoder = packet::Decoder::default();
            let first = n + 50;
            assert!(decoder
                .decode(&bytes[first..first + 3200], &[1])
                .unwrap()
                .1
                .is_empty());
            let (_, frames) = decoder.decode(&bytes[first + 3200..], &[1]).unwrap();
            assert_eq!(frames[0].bytes, payload);
            assert!(frames[0].stamp.clean);
            assert_eq!(call(&writer, 11, &[]), S_OK);
            // IMFStreamSink::Flush distinguishes parent shutdown from removal.
            // https://learn.microsoft.com/windows/win32/api/mfidl/nf-mfidl-imfstreamsink-flush
            assert_eq!(call(&track, 12, &[]), MF_E_SHUTDOWN);
            let mut id = 0xf00du32;
            assert_eq!(call(&track, 8, &[addr_of_mut!(id) as u64]), MF_E_SHUTDOWN);
            assert_eq!(id, 0xf00d);
        }
    }
}

#[test]
fn sink_stream_identity_and_rejected_formats_leave_output_untouched() {
    let _platform = TestPlatform::start();
    unsafe {
        let bs = stream();
        let writer = sink(&bs, false);
        let track = one_stream(&writer);
        let view = writer.query_interface(&IID_IMFASFContentInfo).unwrap();
        let bad = receive_com(|out| MFCreateMediaType(out)).unwrap();
        assert_eq!(
            call(&writer, 4, &[0, bad.as_usize() as u64, 0]),
            MF_E_INVALIDSTREAMNUMBER
        );
        assert_eq!(
            call(&writer, 4, &[2, bad.as_usize() as u64, 0]),
            crate::misc::mferror::MF_E_ASF_UNSUPPORTED_STREAM_TYPE
        );
        let old = receive_com(|out| call(&view, 6, &[out as u64])).unwrap();
        assert_eq!(call(&old, 38, &[bad.as_usize() as u64, 0]), E_INVALIDARG);
        let mut value = 1usize as Object;
        assert_eq!(
            call(
                &old,
                38,
                &[bad.as_usize() as u64, addr_of_mut!(value) as u64]
            ),
            MF_E_INVALIDMEDIATYPE
        );
        assert!(value.is_null());
        assert_eq!(call(&writer, 5, &[1]), S_OK);
        configure_pcm(view.as_ptr());
        assert_eq!(call(&track, 12, &[]), MF_E_STREAMSINK_REMOVED);
        let mut id = 0xf00du32;
        assert_eq!(
            call(&track, 8, &[addr_of_mut!(id) as u64]),
            MF_E_STREAMSINK_REMOVED
        );
        assert_eq!(id, 0xf00d);
        let replacement = one_stream(&writer);
        let sample = receive_com(|out| MFCreateSample(out)).unwrap();
        assert_eq!(
            call(&replacement, 10, &[sample.as_usize() as u64]),
            MF_E_NO_SAMPLE_TIMESTAMP
        );
        assert_eq!(call(&replacement, 11, &[4, 0, 0]), E_INVALIDARG);
        assert_eq!(bs_get_pos(bs.as_ptr()).unwrap(), 0);
        assert_eq!(call(&writer, 11, &[]), S_OK);
        assert_eq!(call(&view, 6, &[addr_of_mut!(value) as u64]), MF_E_SHUTDOWN);
        assert!(value.is_null());
    }
}

#[test]
fn mux_requires_drain_and_splitter_honors_offsets_selection_and_short_reads() {
    let _platform = TestPlatform::start();
    unsafe {
        let ci = receive_com(|out| MFCreateASFContentInfo(out)).unwrap();
        let mux = receive_com(|out| MFCreateASFMultiplexer(out)).unwrap();
        assert_eq!(call(&mux, 3, &[ci.as_usize() as u64]), MF_E_NOT_INITIALIZED);
        configure_pcm(ci.as_ptr());
        let splitter = receive_com(|out| MFCreateASFSplitter(out)).unwrap();
        for obj in [&mux, &splitter] {
            assert_eq!(call(obj, 3, &[ci.as_usize() as u64]), S_OK);
            assert_eq!(call(obj, 4, &[0x8000]), E_INVALIDARG);
        }
        assert_eq!(call(&splitter, 4, &[1]), MF_E_UNSUPPORTED_REPRESENTATION);
        assert_eq!(call(&splitter, 4, &[2]), MF_E_UNSUPPORTED_REPRESENTATION);
        assert_eq!(call(&splitter, 6, &[0, 1]), E_INVALIDARG);
        let id = [1u16, 2u16];
        assert_eq!(
            call(&splitter, 6, &[id.as_ptr() as u64, 2]),
            MF_E_INVALIDSTREAMNUMBER
        );
        assert_eq!(call(&splitter, 6, &[id.as_ptr() as u64, 1]), S_OK);
        let bytes: Vec<u8> = (0..4000).map(|i| (i * 7) as u8).collect();
        let sample = framing::sample(&bytes, 200_000).unwrap();
        let obj = sample.as_usize() as u64;
        assert_eq!(call(&mux, 6, &[2, obj, 0]), MF_E_INVALIDSTREAMNUMBER);
        assert_eq!(call(&mux, 6, &[1, obj, 100_000]), S_OK);
        assert_eq!(call(&mux, 6, &[1, obj, 0]), MF_E_NOTACCEPTING);
        assert_eq!(call(&mux, 9, &[ci.as_usize() as u64]), MF_E_FLUSH_NEEDED);
        assert_eq!(call(&mux, 8, &[]), S_OK);
        for i in 0..2 {
            let mut flags = u32::MAX;
            let pkt = receive_com(|out| call(&mux, 7, &[addr_of_mut!(flags) as u64, out as u64]))
                .unwrap();
            assert_eq!(flags, if i == 0 { 1 } else { 0 });
            let buffer = receive_com(|out| call(&pkt, 41, &[out as u64])).unwrap();
            let p = buffer.as_usize() as u64;
            assert_eq!(call(&splitter, 8, &[p, 3201, 0]), E_INVALIDARG);
            assert_eq!(call(&splitter, 8, &[p, 0, 83]), S_OK);
            assert_eq!(call(&splitter, 8, &[p, 83, 0]), S_OK);
            if i == 1 {
                assert_eq!(call(&splitter, 8, &[p, 0, 0]), MF_E_NOTACCEPTING);
            }
        }
        let mut flags = u32::MAX;
        let mut number = u16::MAX;
        let result = receive_com(|out| {
            call(
                &splitter,
                9,
                &[
                    addr_of_mut!(flags) as u64,
                    addr_of_mut!(number) as u64,
                    out as u64,
                ],
            )
        })
        .unwrap();
        assert_eq!((flags, number), (0, 1));
        let mut pts = 0i64;
        assert_eq!(call(&result, 35, &[addr_of_mut!(pts) as u64]), S_OK);
        assert_eq!(pts, 300_000);
        assert_eq!(read_sample_bytes(result.as_ptr()).unwrap(), bytes);
        let mut stats = [0xbbu8; 10];
        assert_eq!(call(&mux, 10, &[1, stats.as_mut_ptr().add(1) as u64]), S_OK);
        assert_eq!(stats, [0xbb, 1, 0, 0, 0, 0, 0, 0, 0, 0xbb]);
        assert_eq!(call(&mux, 6, &[1, obj, 0]), 0xc00d4652u32 as HRESULT);
        assert_eq!(call(&mux, 9, &[ci.as_usize() as u64]), S_OK);
        assert_eq!(call(&mux, 9, &[ci.as_usize() as u64]), MF_E_NOT_INITIALIZED);
        let buffer = receive_com(|out| MFCreateMemoryBuffer(1024, out)).unwrap();
        let mut size = 0u32;
        assert_eq!(
            call(
                &ci,
                5,
                &[buffer.as_usize() as u64, addr_of_mut!(size) as u64]
            ),
            S_OK
        );
        let parsed = parse_asf_header(&read_buffer_bytes(buffer.as_ptr()).unwrap()).unwrap();
        assert_eq!(parsed.data_packets_count, 2);
        assert_eq!(parsed.play_duration_100ns, 2_800_000);
    }
}

#[test]
fn encoding_property_stores_preserve_values_and_separate_file_and_track_keys() {
    unsafe {
        let ci = receive_com(|out| MFCreateASFContentInfo(out)).unwrap();
        let store = |id| receive_com(|out| call(&ci, 9, &[id, out as u64]));
        assert_eq!(store(128).err(), Some(MF_E_INVALIDSTREAMNUMBER));
        let file = store(0).unwrap();
        let media = store(1).unwrap();
        let mut key = [0u8; 20];
        key[..16].copy_from_slice(&IID_IMFASFProfile.to_bytes());
        key[16] = 4;
        let mut pv = [0u8; 24];
        pv[0] = 19;
        pv[8] = 189;
        assert_eq!(
            call(&media, 6, &[key.as_ptr() as u64, pv.as_ptr() as u64]),
            S_OK
        );
        assert_eq!(call(&media, 7, &[]), S_OK);
        configure_pcm(ci.as_ptr());
        let again = store(1).unwrap();
        assert_eq!(media.as_ptr(), again.as_ptr());
        let mut actual = [0u8; 24];
        assert_eq!(
            call(
                &again,
                5,
                &[key.as_ptr() as u64, actual.as_mut_ptr() as u64]
            ),
            S_OK
        );
        assert_eq!(actual, pv);
        let mut n = 1u32;
        assert_eq!(call(&file, 3, &[addr_of_mut!(n) as u64]), S_OK);
        assert_eq!(n, 0);
    }
}

#[test]
fn source_reassembles_packet_spans_on_demand_and_preserves_the_file_cursor() {
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    let _platform = TestPlatform::start();
    unsafe {
        let payload: Vec<u8> = (0..7500).map(|i| (i * 47 + 11) as u8).collect();
        let bs = pcm_stream(&payload);
        assert_eq!(call(&bs, 7, &[13]), S_OK);
        let source = open_asf_stream(bs.as_ptr()).unwrap();
        assert_eq!(bs_get_pos(bs.as_ptr()).unwrap(), 13);
        let reader = receive_com(|out| {
            MFCreateSourceReaderFromMediaSource(source.as_ptr(), null_mut(), out)
        })
        .unwrap();
        let mut time = -1i64;
        let mut flags = u32::MAX;
        let sample = receive_com(|out| {
            call(
                &reader,
                9,
                &[
                    0,
                    0,
                    0,
                    addr_of_mut!(flags) as u64,
                    addr_of_mut!(time) as u64,
                    out as u64,
                ],
            )
        })
        .unwrap();
        assert_eq!((time, flags), (0, 0));
        assert_eq!(call(&sample, 37, &[addr_of_mut!(time) as u64]), S_OK);
        assert_eq!(time, 7_500 * 625);
        assert_eq!(read_sample_bytes(sample.as_ptr()).unwrap(), payload);
        assert_eq!(bs_get_pos(bs.as_ptr()).unwrap(), 13);
        drop(reader);
        let mut bytes = read_all(&bs);
        let n = parse_asf_header(&bytes).unwrap().header_size as usize;
        bytes[n + 24] ^= 1; // Data Object file identifier must agree with File Properties.
        let inner = ComPtr::from_raw(crate::misc::ole32::memory_stream(&bytes)).unwrap();
        let bad = receive_com(|out| MFCreateMFByteStreamOnStream(inner.as_ptr(), out)).unwrap();
        assert_eq!(
            open_asf_stream(bad.as_ptr()).err(),
            Some(MF_E_ASF_INVALIDDATA)
        );
        assert_eq!(bs_get_pos(bad.as_ptr()).unwrap(), 0);
    }
}

#[test]
fn temporal_index_commits_in_chunks_and_seeks_relative_to_packet_zero() {
    use crate::misc::mf::MFCreateASFIndexerByteStream;
    use crate::misc::wmasf::{ASF_DATA_OBJECT, ASF_INDEX_OBJECT};
    let _platform = TestPlatform::start();
    unsafe {
        let ci = receive_com(|out| MFCreateASFContentInfo(out)).unwrap();
        configure_pcm(ci.as_ptr());
        let mux = receive_com(|out| MFCreateASFMultiplexer(out)).unwrap();
        let writer = receive_com(|out| MFCreateASFIndexer(out)).unwrap();
        assert_eq!(call(&writer, 3, &[4]), MF_E_UNSUPPORTED_REPRESENTATION);
        assert_eq!(call(&writer, 3, &[1]), S_OK);
        assert_eq!(call(&writer, 5, &[ci.as_usize() as u64]), S_OK);
        assert_eq!(call(&writer, 3, &[0]), MF_E_INVALIDREQUEST);
        assert_eq!(call(&mux, 3, &[ci.as_usize() as u64]), S_OK);

        let mut total = u64::MAX;
        let size = addr_of_mut!(total) as u64;
        assert_eq!(call(&writer, 14, &[size]), 0xc00d_4655u32 as HRESULT);
        assert_eq!(total, u64::MAX);
        let mut packets = Vec::new();
        for (time, n) in [(0, 4000), (10_000_000, 1600)] {
            let sample = framing::sample(&vec![0x5c; n], time).unwrap();
            assert_eq!(call(&mux, 6, &[1, sample.as_usize() as u64, 0]), S_OK);
            loop {
                let mut flags = 0u32;
                let packet =
                    receive_com(|out| call(&mux, 7, &[addr_of_mut!(flags) as u64, out as u64]))
                        .unwrap();
                assert_eq!(call(&writer, 12, &[packet.as_usize() as u64]), S_OK);
                packets.extend(read_sample_bytes(packet.as_ptr()).unwrap());
                if flags == 0 {
                    break;
                }
            }
        }
        assert_eq!(packets.len(), 3 * 3200);
        assert_eq!(call(&writer, 7, &[0, 0]), 0xc00d_4650u32 as HRESULT);
        let mut desc = [0xccu8; 94];
        let d = desc.as_mut_ptr().add(1);
        let mut key = [0u8; 21];
        key[17] = 1;
        let id = key.as_ptr().add(1) as u64;
        let mut bytes = 91u32;
        let mut indexed = -1;
        let status = [
            id,
            addr_of_mut!(indexed) as u64,
            d as u64,
            addr_of_mut!(bytes) as u64,
        ];
        assert_eq!(call(&writer, 9, &status), MF_E_BUFFERTOOSMALL);
        assert_eq!((indexed, bytes), (TRUE, 92));
        assert_eq!(desc, [0xcc; 94]);
        assert_eq!(call(&writer, 9, &status), S_OK);
        assert_eq!((desc[0], desc[17], desc[21], desc[93]), (0xcc, 1, 4, 0xcc));
        assert_eq!(d.add(88).cast::<u32>().read_unaligned(), 1000);
        assert_eq!(call(&writer, 10, &[d as u64, 92, 0]), MF_E_INVALIDREQUEST);
        assert_eq!(call(&mux, 9, &[ci.as_usize() as u64]), S_OK);
        assert_eq!(call(&writer, 13, &[ci.as_usize() as u64]), S_OK);
        assert_eq!(
            call(&writer, 13, &[ci.as_usize() as u64]),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(call(&writer, 14, &[size]), S_OK);
        assert_eq!(total, 58);

        let buf = receive_com(|out| MFCreateMemoryBuffer(7, out)).unwrap();
        let mut index = Vec::new();
        while index.len() < total as usize {
            assert_eq!(
                call(&writer, 15, &[buf.as_usize() as u64, index.len() as u64]),
                S_OK
            );
            let part = read_buffer_bytes(buf.as_ptr()).unwrap();
            assert_eq!(part.len(), 7.min(total as usize - index.len()));
            index.extend(part);
        }
        assert_eq!(&index[..16], &ASF_INDEX_OBJECT.to_bytes());
        assert_eq!(&index[54..], &6400u32.to_le_bytes());
        let section = serialize_content_info_header(ci_ref(ci.as_usize()).unwrap()).unwrap();
        let parsed = parse_asf_header(&section).unwrap();
        let (header, prefix) = section.split_at(parsed.header_size as usize);
        assert_eq!(prefix.len(), header::DATA_HEADER);
        let mut offset = u64::MAX;
        assert_eq!(
            call(
                &writer,
                6,
                &[ci.as_usize() as u64, addr_of_mut!(offset) as u64]
            ),
            S_OK
        );
        assert_eq!(offset, (header.len() + 50 + packets.len()) as u64);
        assert_eq!(parsed.file_size, offset + total);
        assert_eq!(&header[header.len() - 4..], &[1, 0, 2, 0]);

        let content = stream();
        let mut data = ASF_DATA_OBJECT.to_bytes().to_vec();
        data.extend_from_slice(&(50 + packets.len() as u64).to_le_bytes());
        data.extend_from_slice(&parsed.file_id.to_bytes());
        data.extend_from_slice(&3u64.to_le_bytes());
        data.extend_from_slice(&[1, 1]);
        assert_eq!(prefix, data);
        for section in [header, prefix, packets.as_slice()] {
            assert_eq!(bs_write_all(content.as_ptr(), section), S_OK);
        }
        let suffix =
            receive_com(|out| MFCreateASFIndexerByteStream(content.as_ptr(), offset, out)).unwrap();
        assert_eq!(bs_write_all(suffix.as_ptr(), &index), S_OK);
        let reader = receive_com(|out| MFCreateASFIndexer(out)).unwrap();
        assert_eq!(call(&reader, 5, &[ci.as_usize() as u64]), S_OK);
        assert_eq!(call(&reader, 10, &[d as u64, 92, 1]), MF_E_INVALIDREQUEST);
        let streams = [suffix.as_ptr()];
        assert_eq!(call(&reader, 7, &[streams.as_ptr() as u64, 1]), S_OK);
        assert_eq!(bs_get_pos(suffix.as_ptr()).unwrap(), total);
        assert_eq!(bs_get_pos(content.as_ptr()).unwrap(), offset);

        let mut seek = [0u8; 25];
        seek[1] = 20;
        seek[9..17].copy_from_slice(&10_000_000i64.to_le_bytes());
        let mut packet = u64::MAX;
        let mut approx = -1i64;
        let mut payload = u32::MAX;
        let args = [
            seek.as_ptr().add(1) as u64,
            id,
            addr_of_mut!(packet) as u64,
            addr_of_mut!(approx) as u64,
            addr_of_mut!(payload) as u64,
        ];
        assert_eq!(call(&reader, 11, &args), S_OK);
        assert_eq!((packet, approx, payload), (6400, 10_000_000, 0));
        seek[1] = 3;
        assert_eq!(call(&reader, 11, &args), E_INVALIDARG);
        assert_eq!(seek[1], 3);
        assert_eq!(packet, 6400);
    }
}
