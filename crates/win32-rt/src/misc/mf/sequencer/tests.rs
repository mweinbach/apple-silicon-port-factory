use super::*;
use crate::misc::mf::{
    wave_source, MFCreateAggregateSource, MFCreateSequencerSegmentOffset, MFCreateSequencerSource,
    MFCreateTopology, MFCreateTopologyNode, tests::TestPlatform, ME_END_OF_STREAM, ME_MEDIA_SAMPLE,
    MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE,
    MF_TOPONODE_STREAM_DESCRIPTOR,
};
use crate::misc::mferror::{
    MF_E_ATTRIBUTENOTFOUND, MF_E_INVALID_POSITION, MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_UNSUPPORTED_REPRESENTATION,
};
use crate::misc::mfplat::{MFCreateCollection, MFCreateMFByteStreamOnStream};
use crate::misc::ole32::{CreateStreamOnHGlobal, PropVariantClear};
use std::ptr::addr_of_mut;
use std::time::{Duration, Instant};

unsafe fn get(object: &ComPtr, slot: usize) -> ComPtr {
    receive_com(|out| com_call_slot(object.as_ptr(), slot, out as u64, 0, 0)).unwrap()
}

unsafe fn call(object: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(object.as_ptr(), slot, args).unwrap() as HRESULT
}

unsafe fn receive(object: &ComPtr, expected: u32) -> ComPtr {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let event = receive_com(|p| call(object, 3, &[1, p as u64]));
        if matches!(event, Err(MF_E_NO_EVENTS_AVAILABLE)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let event = event.unwrap();
        let hr = number(event.as_ptr(), 35).unwrap() as HRESULT;
        assert_eq!(hr, S_OK, "status {hr:#x} waiting for {expected}");
        assert_eq!(number(event.as_ptr(), 33).unwrap(), expected);
        return event;
    }
}

unsafe fn object(event: ComPtr) -> ComPtr {
    let mut prop = [0u64; 3];
    assert_eq!(call(&event, 36, &[prop.as_mut_ptr() as u64]), S_OK);
    assert_eq!(prop[0] as u16, 13);
    ComPtr::from_raw(prop[1] as Object).unwrap()
}

unsafe fn wave(value: u8) -> ComPtr {
    let mut wav = *b"RIFF,\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x08\0\0\0........";
    wav[44..].fill(value);
    let mem = receive_com(|p| CreateStreamOnHGlobal(null_mut(), 1, p)).unwrap();
    let bs = receive_com(|p| MFCreateMFByteStreamOnStream(mem.as_ptr(), p)).unwrap();
    let mut written = 0u32;
    assert_eq!(
        call(
            &bs,
            12,
            &[
                wav.as_ptr() as u64,
                wav.len() as u64,
                addr_of_mut!(written) as u64
            ]
        ),
        S_OK
    );
    assert_eq!(written as usize, wav.len());
    wave_source::open(&bs).unwrap()
}

unsafe fn attach(graph: &ComPtr, source: &ComPtr) {
    let node = receive_com(|p| MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, p)).unwrap();
    let pd = get(source, 8);
    let mut selected = 0i32;
    let sd = receive_com(|p| call(&pd, 34, &[0, addr_of_mut!(selected) as u64, p as u64])).unwrap();
    for (key, value) in [
        (MF_TOPONODE_SOURCE, source),
        (MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd),
        (MF_TOPONODE_STREAM_DESCRIPTOR, &sd),
    ] {
        segments::set(node.as_ptr(), &key, value.as_ptr()).unwrap();
    }
    assert_eq!(call(graph, 34, &[node.as_ptr() as u64]), S_OK);
}

unsafe fn graph(source: &ComPtr) -> ComPtr {
    let graph = receive_com(|p| MFCreateTopology(p)).unwrap();
    attach(&graph, source);
    graph
}

unsafe fn append_to(seq: &ComPtr, graph: &ComPtr, flags: u32) -> u32 {
    let mut bytes = [0xddu8; 5];
    let out = bytes.as_mut_ptr().add(1).cast::<u32>();
    assert_eq!(
        call(seq, 3, &[graph.as_ptr() as u64, flags as u64, out as u64]),
        S_OK
    );
    assert_eq!(bytes[0], 0xdd);
    let id = out.read_unaligned();
    assert_ne!(id, INVALID_ID);
    id
}

unsafe fn original(seq: &ComPtr, pd: &ComPtr, expected: u32) -> ComPtr {
    let mut id = INVALID_ID;
    let graph = receive_com(|p| {
        call(
            seq,
            5,
            &[pd.as_ptr() as u64, addr_of_mut!(id) as u64, p as u64],
        )
    })
    .unwrap();
    assert_eq!(id, expected);
    graph
}

unsafe fn start(source: &ComPtr, pd: &ComPtr) -> HRESULT {
    let at = [20u64, 0, 0];
    call(source, 9, &[pd.as_ptr() as u64, 0, at.as_ptr() as u64])
}

unsafe fn new() -> (ComPtr, ComPtr) {
    let seq = receive_com(|p| MFCreateSequencerSource(null_mut(), p)).unwrap();
    let source = seq.query_interface(&IID_IMFMediaSource).unwrap();
    (seq, source)
}

#[test]
fn sdk_interfaces_topology_rewriting_and_invalid_inputs_are_independent() {
    let _platform = TestPlatform::start();
    unsafe {
        type Factory = unsafe extern "win64" fn(Object, *mut Object) -> HRESULT;
        let factory: Factory = MFCreateSequencerSource;
        assert_eq!(
            crate::lookup("mf.dll", "MFCreateSequencerSource"),
            Some(factory as *const ())
        );
        assert_eq!(factory(null_mut(), null_mut()), E_POINTER);
        let mut out = [0xffu8; 9];
        let ptr = out.as_mut_ptr().add(1).cast::<Object>();
        assert_eq!(factory(out.as_mut_ptr().cast(), ptr), E_INVALIDARG);
        assert!(ptr.read_unaligned().is_null());
        assert_eq!(factory(null_mut(), ptr), S_OK);
        assert_eq!(out[0], 0xff);
        let seq = ComPtr::from_raw(ptr.read_unaligned()).unwrap();
        for iid in [
            IID_SEQUENCER,
            IID_IMFMediaSource,
            IID_IMFMediaEventGenerator,
            IID_TOPOLOGY_PROVIDER,
            IID_PRESENTATION_PROVIDER,
            IID_IMFGetService,
        ] {
            let value = seq.query_interface(&iid).unwrap();
            assert_eq!(
                value.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                seq.as_ptr()
            );
        }
        let media = seq.query_interface(&IID_IMFMediaSource).unwrap();
        assert_eq!(number(media.as_ptr(), 7).unwrap() & 0x10, 0x10);
        assert_eq!(call(&media, 8, &[ptr as u64]), MF_E_NOT_INITIALIZED);
        assert!(ptr.read_unaligned().is_null());
        let mut failed = 3u32;
        assert_eq!(
            call(&seq, 3, &[0, 0, addr_of_mut!(failed) as u64]),
            E_INVALIDARG
        );
        assert_eq!(failed, INVALID_ID);
        let native = wave(9);
        let missing = graph(&native);
        let node = segments::node(missing.as_ptr(), 0).unwrap();
        assert_eq!(
            call(&node, 19, &[&MF_TOPONODE_SOURCE as *const Guid as u64]),
            S_OK
        );
        assert_eq!(
            call(
                &seq,
                3,
                &[missing.as_ptr() as u64, 0, addr_of_mut!(failed) as u64]
            ),
            MF_E_ATTRIBUTENOTFOUND
        );
        let input = graph(&native);
        let first = append_to(&seq, &input, LAST);
        let pd = get(&media, 8);
        let cloned = get(&pd, 37);
        assert_eq!(original(&seq, &cloned, first).as_ptr(), input.as_ptr());
        let provider = seq.query_interface(&IID_TOPOLOGY_PROVIDER).unwrap();
        let modified =
            receive_com(|p| call(&provider, 3, &[cloned.as_ptr() as u64, p as u64])).unwrap();
        assert_ne!(modified.as_ptr(), input.as_ptr());
        for (graph, expected) in [(&input, &native), (&modified, &media)] {
            let node = segments::node(graph.as_ptr(), 0).unwrap();
            let actual =
                segments::get(node.as_ptr(), &MF_TOPONODE_SOURCE, &IID_IMFMediaSource).unwrap();
            assert_eq!(actual.as_ptr(), expected.as_ptr());
        }
        let updated = segments::node(modified.as_ptr(), 0).unwrap();
        let mut element = INVALID_ID;
        assert_eq!(
            call(
                &updated,
                7,
                &[
                    &segments::ELEMENT_ID as *const Guid as u64,
                    addr_of_mut!(element) as u64
                ]
            ),
            S_OK
        );
        assert_eq!(element, first);
        assert_eq!(
            call(&provider, 3, &[get(&native, 8).as_ptr() as u64, ptr as u64]),
            E_INVALIDARG
        );
        assert!(ptr.read_unaligned().is_null());
        let collection = receive_com(|p| MFCreateCollection(p)).unwrap();
        assert_eq!(call(&collection, 5, &[media.as_ptr() as u64]), S_OK);
        ptr.write_unaligned(seq.as_ptr());
        assert_eq!(
            MFCreateAggregateSource(collection.as_ptr(), ptr),
            MF_E_UNSUPPORTED_REPRESENTATION
        );
        assert!(ptr.read_unaligned().is_null());
        let combined = graph(&native);
        attach(&combined, &wave(6));
        assert_eq!(
            call(
                &seq,
                3,
                &[combined.as_ptr() as u64, 0, addr_of_mut!(failed) as u64]
            ),
            MF_E_UNSUPPORTED_REPRESENTATION
        );
        assert_eq!(call(&cloned, 36, &[0]), S_OK);
        assert_eq!(
            start(&media, &cloned),
            MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED
        );
        assert_eq!(call(&media, 12, &[]), S_OK);
        assert_eq!(call(&seq, 4, &[first as u64]), MF_E_SHUTDOWN);
        assert_eq!(call(&media, 12, &[]), MF_E_SHUTDOWN);
    }
}

unsafe fn consume(stream: &ComPtr, expected: &[u8]) {
    receive(stream, 202);
    assert_eq!(call(stream, 9, &[0]), S_OK);
    let sample = object(receive(stream, ME_MEDIA_SAMPLE));
    let buffer = get(&sample, 41);
    let mut data = null_mut::<u8>();
    let mut length = 0u32;
    assert_eq!(
        call(
            &buffer,
            3,
            &[addr_of_mut!(data) as u64, 0, addr_of_mut!(length) as u64]
        ),
        S_OK
    );
    let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
    assert_eq!(call(&buffer, 4, &[]), S_OK);
    assert_eq!(bytes.as_slice(), expected);
    assert_eq!(call(stream, 9, &[0]), S_OK);
    receive(stream, ME_END_OF_STREAM);
}

#[test]
fn consecutive_segments_preroll_then_forward_pcm_and_one_final_end() {
    let _platform = TestPlatform::start();
    unsafe {
        let (seq, media) = new();
        let a = graph(&wave(0x12));
        let b = graph(&wave(0xf6));
        let first = append_to(&seq, &a, 0);
        let second = append_to(&seq, &b, LAST);
        assert_ne!(first, second);
        let pd = get(&media, 8);
        assert_eq!(original(&seq, &pd, first).as_ptr(), a.as_ptr());
        assert_eq!(start(&media, &pd), S_OK);
        let one = object(receive(&media, ME_NEW_STREAM));
        assert_eq!(get(&one, 7).as_ptr(), media.as_ptr());
        receive(&media, ME_SOURCE_STARTED);
        let preroll = object(receive(&media, ME_NEW_PRESENTATION));
        assert_eq!(original(&seq, &preroll, second).as_ptr(), b.as_ptr());
        assert_eq!(
            get(&one, 8).as_ptr(),
            segments::identity(pd.as_ptr()).unwrap().as_ptr()
        );
        consume(&one, &[0x12; 8]);
        receive(&media, ME_END_SEGMENT);
        let two = object(receive(&media, ME_NEW_STREAM));
        assert_eq!(get(&two, 7).as_ptr(), media.as_ptr());
        assert_eq!(
            get(&two, 8).as_ptr(),
            segments::identity(preroll.as_ptr()).unwrap().as_ptr()
        );
        receive(&media, ME_SOURCE_STARTED);
        assert_eq!(call(&one, 9, &[0]), MF_E_INVALIDREQUEST);
        consume(&two, &[0xf6; 8]);
        receive(&media, ME_END_OF_PRESENTATION);
        let mut empty = null_mut::<c_void>();
        assert_eq!(
            call(&media, 3, &[1, addr_of_mut!(empty) as u64]),
            MF_E_NO_EVENTS_AVAILABLE
        );
        assert_eq!(call(&media, 12, &[]), S_OK);
        assert_eq!(call(&two, 9, &[0]), MF_E_SHUTDOWN);
    }
}

#[test]
fn duplicate_identifiers_async_update_and_segment_offset_keep_distinct_contexts() {
    let _platform = TestPlatform::start();
    unsafe {
        let (seq, media) = new();
        let input = graph(&wave(1));
        let old = append_to(&seq, &input, LAST);
        let keep = append_to(&seq, &input, LAST);
        let pd = get(&media, 8);
        assert_ne!(old, keep);
        assert_eq!(call(&seq, 7, &[old as u64, 4]), E_INVALIDARG);
        assert_eq!(call(&seq, 7, &[old as u64, 0]), S_OK);
        assert_eq!(call(&seq, 4, &[old as u64]), S_OK);
        assert_eq!(call(&seq, 4, &[old as u64]), UNKNOWN_ID);
        let mut canceled_id = INVALID_ID;
        let mut stale = media.as_ptr();
        assert_eq!(
            call(
                &seq,
                5,
                &[
                    pd.as_ptr() as u64,
                    addr_of_mut!(canceled_id) as u64,
                    addr_of_mut!(stale) as u64
                ]
            ),
            CANCELED
        );
        assert_eq!(canceled_id, old);
        assert!(stale.is_null());
        let pd2 = get(&media, 8);
        assert_eq!(original(&seq, &pd2, keep).as_ptr(), input.as_ptr());
        let replacement = graph(&wave(2));
        assert_eq!(
            call(&seq, 6, &[keep as u64, replacement.as_ptr() as u64]),
            S_OK
        );
        receive(&media, ME_TOPOLOGY_UPDATED);
        let updated = get(&media, 8);
        assert_eq!(
            original(&seq, &updated, keep).as_ptr(),
            replacement.as_ptr()
        );
        assert_eq!(call(&seq, 5, &[pd2.as_ptr() as u64, 0, 0]), CANCELED);
        let mut position = [0u8; 25];
        let offset = position.as_mut_ptr().add(1);
        let format = &control::SEGMENT_OFFSET as *const Guid as u64;
        assert_eq!(
            call(&media, 9, &[updated.as_ptr() as u64, format, offset as u64]),
            MF_E_INVALID_POSITION
        );
        assert_eq!(MFCreateSequencerSegmentOffset(keep, 2500, offset), S_OK);
        assert_eq!(
            call(&media, 9, &[updated.as_ptr() as u64, format, offset as u64]),
            S_OK
        );
        assert_eq!(PropVariantClear(offset), S_OK);
        let stream = object(receive(&media, ME_NEW_STREAM));
        receive(&media, ME_SOURCE_STARTED);
        consume(&stream, &[2; 4]);
        receive(&media, ME_END_OF_PRESENTATION);
        assert_eq!(call(&media, 12, &[]), S_OK);
    }
}
