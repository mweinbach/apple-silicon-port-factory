//! IMFASFContentInfo accepts header fragments. A malformed replacement
//! cannot displace an already parsed section or expose a partially built profile.

use super::*;
use crate::misc::mferror::MF_S_ASF_PARSEINPROGRESS;

unsafe fn buffer(data: &[u8]) -> ComPtr {
    let buffer = receive_com(|out| MFCreateMemoryBuffer(data.len() as u32, out)).unwrap();
    assert_eq!(write_buffer_bytes(buffer.as_ptr(), data), S_OK);
    buffer
}

unsafe fn header(ci: &ComPtr) -> Vec<u8> {
    let mut size = 0u32;
    assert_eq!(call(ci, 5, &[0, addr_of_mut!(size) as u64]), S_OK);
    let data = receive_com(|out| MFCreateMemoryBuffer(size, out)).unwrap();
    assert_eq!(
        call(ci, 5, &[data.as_usize() as u64, addr_of_mut!(size) as u64]),
        S_OK
    );
    let result = read_buffer_bytes(data.as_ptr()).unwrap();
    assert_eq!(result.len(), size as usize);
    result
}

unsafe fn parse(ci: &ComPtr, data: &ComPtr, offset: u64) -> HRESULT {
    call(ci, 4, &[data.as_usize() as u64, offset])
}

unsafe fn refs(buffer: &ComPtr, expected: u32) {
    assert_eq!(com_call_add_ref(buffer.as_ptr()), expected + 1);
    assert_eq!(com_call_release(buffer.as_ptr()), expected);
}

#[test]
fn exact_size_prefix_fragment_lifetime_and_transactional_replacement() {
    let _platform = TestPlatform::start();
    unsafe {
        let bytes = read_all(&pcm_stream(&[2, 0, 4, 0, 6, 0]));
        let raw_len = u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize;
        let target = &bytes[..raw_len + 50];
        let ci = receive_com(|out| MFCreateASFContentInfo(out)).unwrap();
        let mut size = [0xabu8; 10];
        let out = size.as_mut_ptr().add(1).cast::<u64>();
        let measure = |b: &ComPtr| call(&ci, 3, &[b.as_usize() as u64, out as u64]);
        assert_eq!(measure(&buffer(&bytes[..23])), MF_E_BUFFERTOOSMALL);
        assert_eq!(size, [0xab; 10]);
        let prefix = buffer(&bytes[..24]);
        assert_eq!(measure(&prefix), S_OK);
        assert_eq!(out.read_unaligned() as usize, target.len());
        assert_eq!((size[0], size[9]), (0xab, 0xab));
        assert_eq!(parse(&ci, &prefix, 0), MF_E_BUFFERTOOSMALL);
        let first = buffer(&bytes[..30]);
        assert_eq!(parse(&ci, &first, 0), MF_S_ASF_PARSEINPROGRESS);
        refs(&first, 2);
        let mut profile: Object = 1usize as Object;
        assert_eq!(
            call(&ci, 6, &[addr_of_mut!(profile) as u64]),
            MF_E_NOT_INITIALIZED
        );
        assert!(profile.is_null());
        let middle = buffer(&bytes[30..raw_len]);
        assert_eq!(parse(&ci, &middle, 31), MF_E_ASF_INVALIDDATA);
        assert_eq!(parse(&ci, &middle, 30), MF_S_ASF_PARSEINPROGRESS);
        refs(&middle, 2);
        let tail = buffer(&bytes[raw_len..]);
        assert_eq!(parse(&ci, &tail, raw_len as u64), S_OK);
        refs(&first, 1);
        refs(&middle, 1);
        refs(&tail, 1);
        assert_eq!(header(&ci), target);

        let mut damaged = target.to_vec();
        damaged[raw_len + 24] ^= 1;
        assert_eq!(parse(&ci, &buffer(&damaged), 0), MF_E_ASF_INVALIDDATA);
        assert_eq!(header(&ci), target);
        let mut malformed = target.to_vec();
        malformed[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse(&ci, &buffer(&malformed), 0), MF_E_ASF_INVALIDDATA);
        assert_eq!(header(&ci), target);
        let mut excessive = bytes[..24].to_vec();
        excessive[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(measure(&buffer(&excessive)), MF_E_ASF_INVALIDDATA);
        assert_eq!(out.read_unaligned() as usize, target.len());

        assert_eq!(parse(&ci, &first, 0), MF_S_ASF_PARSEINPROGRESS);
        assert_eq!(header(&ci), target);
        refs(&first, 2);
        configure_pcm(ci.as_ptr());
        refs(&first, 1);
        assert_eq!(parse(&ci, &middle, 30), MF_E_ASF_INVALIDDATA);
        let fresh = header(&ci);
        assert_ne!(&fresh[54..70], &target[54..70]);
        assert_eq!(&fresh[fresh.len() - 10..], &[0, 0, 0, 0, 0, 0, 0, 0, 1, 1]);
    }
}

#[test]
fn sink_content_view_retains_incomplete_inputs_and_releases_on_complete() {
    let _platform = TestPlatform::start();
    unsafe {
        let bytes = read_all(&pcm_stream(&[1, 0, 2, 0, 3, 0]));
        let offset = header_input::size(&bytes).unwrap();
        let bs = stream();
        let writer = sink(&bs, false);
        let view = writer.query_interface(&IID_IMFASFContentInfo).unwrap();
        let active = header(&view);
        let first = buffer(&bytes[..offset - 1]);
        assert_eq!(parse(&view, &first, 0), MF_S_ASF_PARSEINPROGRESS);
        refs(&first, 2);
        assert_eq!(header(&view), active);
        let end = buffer(&bytes[offset - 1..offset]);
        assert_eq!(parse(&view, &end, (offset - 1) as u64), S_OK);
        refs(&first, 1);
        assert_eq!(header(&view), &bytes[..offset]);
        let track = one_stream(&writer);
        let sample = framing::sample(&[2, 0, 4, 0], 0).unwrap();
        assert_eq!(call(&track, 10, &[sample.as_usize() as u64]), S_OK);
        assert_eq!(call(&writer, 12, &[0, 0]), S_OK);
        let latest = read_all(&bs);
        assert_eq!(
            header(&view),
            &latest[..header_input::size(&latest).unwrap()]
        );
        assert_eq!(call(&writer, 11, &[]), S_OK);
    }
}

#[test]
fn an_early_index_survives_end_but_not_a_new_mux_session() {
    let _platform = TestPlatform::start();
    unsafe {
        let ci = receive_com(|out| MFCreateASFContentInfo(out)).unwrap();
        configure_pcm(ci.as_ptr());
        let mux = receive_com(|out| MFCreateASFMultiplexer(out)).unwrap();
        let idx = receive_com(|out| MFCreateASFIndexer(out)).unwrap();
        let p = ci.as_usize() as u64;
        let placeholder = header(&ci);
        assert_eq!(call(&idx, 3, &[1]), S_OK);
        assert_eq!(call(&idx, 5, &[p]), S_OK);
        for indexed in [true, false] {
            assert_eq!(call(&mux, 3, &[p]), S_OK);
            let sample = framing::sample(&[0x15, 0, 0x24, 1], 0).unwrap();
            assert_eq!(call(&mux, 6, &[1, sample.as_usize() as u64, 0]), S_OK);
            let mut flags = 1u32;
            let packet =
                receive_com(|out| call(&mux, 7, &[addr_of_mut!(flags) as u64, out as u64]))
                    .unwrap();
            assert_eq!(flags, 0);
            let mut suffix = 0u64;
            if indexed {
                assert_eq!(call(&idx, 12, &[packet.as_usize() as u64]), S_OK);
                assert_eq!(call(&idx, 13, &[p]), S_OK);
                assert_eq!(call(&idx, 14, &[addr_of_mut!(suffix) as u64]), S_OK);
                assert!(suffix > 0);
            }
            assert_eq!(call(&mux, 9, &[p]), S_OK);
            let revised = header(&ci);
            assert_eq!(revised.len(), placeholder.len());
            let file = parse_asf_header(&revised).unwrap();
            assert_eq!(file.data_packets_count, 1);
            assert_eq!(file.file_size, revised.len() as u64 + 3200 + suffix);
        }
    }
}

#[test]
fn a_replaced_profile_cannot_receive_an_old_mux_or_index() {
    let _platform = TestPlatform::start();
    unsafe {
        let ci = receive_com(|out| MFCreateASFContentInfo(out)).unwrap();
        configure_pcm(ci.as_ptr());
        let mux = receive_com(|out| MFCreateASFMultiplexer(out)).unwrap();
        let idx = receive_com(|out| MFCreateASFIndexer(out)).unwrap();
        let p = ci.as_usize() as u64;
        assert_eq!(call(&idx, 3, &[1]), S_OK);
        assert_eq!(call(&idx, 5, &[p]), S_OK);
        assert_eq!(call(&mux, 3, &[p]), S_OK);
        let sample = framing::sample(&[2, 0, 4, 0], 0).unwrap();
        assert_eq!(call(&mux, 6, &[1, sample.as_usize() as u64, 0]), S_OK);
        assert_eq!(call(&mux, 3, &[p]), MF_E_FLUSH_NEEDED);
        let mut flags = 1u32;
        let packet =
            receive_com(|out| call(&mux, 7, &[addr_of_mut!(flags) as u64, out as u64])).unwrap();
        assert_eq!(flags, 0);
        assert_eq!(call(&idx, 12, &[packet.as_usize() as u64]), S_OK);
        configure_pcm(ci.as_ptr());
        let fresh = header(&ci);
        assert_eq!(call(&mux, 9, &[p]), MF_E_INVALIDREQUEST);
        assert_eq!(call(&idx, 13, &[p]), MF_E_INVALIDREQUEST);
        assert_eq!(header(&ci), fresh);
        assert_eq!(parse_asf_header(&fresh).unwrap().data_packets_count, 0);
    }
}
