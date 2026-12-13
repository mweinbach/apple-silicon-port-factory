//! Two independent, in-memory WAVE sources both expose local stream ID 1.
//! Verify public descriptor IDs, real stream callbacks, sample ownership and
//! selected source lifetimes through the actual registered tables.

use super::*;
use crate::misc::mf::{
    source_reader::{ME_STREAM_SEEKED, ME_STREAM_STARTED},
    wave_source, tests::TestPlatform, ME_END_OF_STREAM, ME_MEDIA_SAMPLE, ME_STREAM_PAUSED,
    ME_STREAM_STOPPED,
};
use crate::misc::mferror::{MF_E_END_OF_STREAM, MF_E_NO_EVENTS_AVAILABLE};
use crate::misc::mfplat::{MFCreateCollection, MFCreateMFByteStreamOnStream};
use crate::misc::ole32::CreateStreamOnHGlobal;
use crate::types::TRUE;
use std::time::{Duration, Instant};

type Factory = unsafe extern "win64" fn(Object, *mut Object) -> HRESULT;

unsafe fn factory() -> Factory {
    std::mem::transmute(crate::lookup("mf.dll", "MFCreateAggregateSource").unwrap())
}

unsafe fn call(obj: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    invoke(obj.as_ptr(), slot, args)
}

unsafe fn get(obj: &ComPtr, slot: usize) -> ComPtr {
    receive_com(|out| call(obj, slot, &[out as u64])).unwrap()
}

unsafe fn collection() -> ComPtr {
    receive_com(|out| MFCreateCollection(out)).unwrap()
}

unsafe fn wave(value: u8, frames: usize) -> ComPtr {
    let mut bytes =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data"
            .to_vec();
    let len = (frames * 2) as u32;
    bytes[4..8].copy_from_slice(&(36 + len).to_le_bytes());
    bytes.extend(len.to_le_bytes());
    bytes.resize(44 + len as usize, value);
    let mem = receive_com(|out| CreateStreamOnHGlobal(null_mut(), TRUE, out)).unwrap();
    let bs = receive_com(|out| MFCreateMFByteStreamOnStream(mem.as_ptr(), out)).unwrap();
    let mut written = 0u32;
    assert_eq!(
        call(
            &bs,
            12,
            &[
                bytes.as_ptr() as u64,
                bytes.len() as u64,
                addr_of_mut!(written) as u64,
            ]
        ),
        S_OK
    );
    assert_eq!(written as usize, bytes.len());
    wave_source::open(&bs).unwrap()
}

unsafe fn aggregate(sources: &[&ComPtr]) -> ComPtr {
    let list = collection();
    for item in sources {
        assert_eq!(call(&list, 5, &[item.as_ptr() as u64]), S_OK);
    }
    let mut bytes = [0xa5u8; 10];
    let p = bytes.as_mut_ptr().add(1).cast::<Object>();
    assert_eq!(factory()(list.as_ptr(), p), S_OK);
    assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
    ComPtr::from_raw(p.read_unaligned()).unwrap()
}

unsafe fn descriptor(pd: &ComPtr, i: u32, expected: bool) -> ComPtr {
    let mut on = 0i32;
    let sd = receive_com(|out| call(pd, 34, &[u64::from(i), addr_of_mut!(on) as u64, out as u64]))
        .unwrap();
    assert_eq!(on != 0, expected);
    sd
}

unsafe fn next(obj: &ComPtr, expected: u32) -> ComPtr {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let event = receive_com(|out| call(obj, 3, &[1, out as u64]));
        if matches!(event, Err(MF_E_NO_EVENTS_AVAILABLE)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let event = event.unwrap();
        assert_eq!(read_u32(event.as_ptr(), 33).unwrap(), expected);
        assert_eq!(read_u32(event.as_ptr(), 35).unwrap() as HRESULT, S_OK);
        return event;
    }
}

unsafe fn value(event: &ComPtr) -> ComPtr {
    let mut pv = [0u64; 3];
    assert_eq!(call(event, 36, &[pv.as_mut_ptr() as u64]), S_OK);
    assert_eq!(pv[0] as u16, 13);
    // GetValue returned an owned VT_UNKNOWN. Transfer the reference.
    ComPtr::from_raw(pv[1] as Object).unwrap()
}

unsafe fn announcements(source: &ComPtr, kind: u32) -> Vec<ComPtr> {
    let mut streams = Vec::new();
    for _ in 0..2 {
        let event = next(source, kind);
        let stream = value(&event);
        assert_eq!(get(&stream, 7).as_ptr(), source.as_ptr());
        let sd = get(&stream, 8);
        let id = read_u32(sd.as_ptr(), 33).unwrap();
        streams.push((id, stream));
    }
    streams.sort_by_key(|s| s.0);
    assert_eq!((streams[0].0, streams[1].0), (1, 2));
    streams.into_iter().map(|pair| pair.1).collect()
}

unsafe fn start(source: &ComPtr, pd: &ComPtr, ticks: i64) -> HRESULT {
    let mut position = [0u8; 25];
    position[1] = 20; // VT_I8
    position[9..17].copy_from_slice(&ticks.to_le_bytes());
    call(
        source,
        9,
        &[
            pd.as_ptr() as u64,
            &Guid::ZERO as *const Guid as u64,
            position.as_ptr().add(1) as u64,
        ],
    )
}

#[test]
fn factory_rejects_invalid_collections_and_preserves_stream_handlers() {
    let _platform = TestPlatform::start();
    unsafe {
        let list = collection();
        let mut out = 1usize as Object;
        assert_eq!(factory()(null_mut(), &mut out), E_POINTER);
        assert!(out.is_null());
        assert_eq!(factory()(list.as_ptr(), null_mut()), E_POINTER);
        assert_eq!(factory()(list.as_ptr(), &mut out), E_INVALIDARG);
        let wrong = collection();
        assert_eq!(call(&list, 5, &[wrong.as_ptr() as u64]), S_OK);
        assert_eq!(factory()(list.as_ptr(), &mut out), E_NOINTERFACE);
        let list = collection();
        let a = wave(1, 4);
        let b = wave(2, 6);
        for _ in 0..2 {
            assert_eq!(call(&list, 5, &[a.as_ptr() as u64]), S_OK);
        }
        assert_eq!(factory()(list.as_ptr(), &mut out), E_INVALIDARG);
        let source = aggregate(&[&a, &b]);
        assert_eq!(read_u32(source.as_ptr(), 7).unwrap(), 0x86);
        let pd = get(&source, 8);
        assert_eq!(read_u32(pd.as_ptr(), 33).unwrap(), 2);
        for (i, member) in [&a, &b].into_iter().enumerate() {
            let original = descriptor(&get(member, 8), 0, true);
            let public = descriptor(&pd, i as u32, true);
            assert_eq!(read_u32(original.as_ptr(), 33).unwrap(), 1);
            assert_eq!(read_u32(public.as_ptr(), 33).unwrap(), 1 + i as u32);
            assert_eq!(get(&public, 34).as_ptr(), get(&original, 34).as_ptr());
        }
        for (key, expected) in [
            (guid("6c990d33-bb8e-477a-8598-0d5d96fcd88a"), 7500),
            (guid("6c990d34-bb8e-477a-8598-0d5d96fcd88a"), 108),
        ] {
            let mut value = 0u64;
            assert_eq!(
                call(
                    &pd,
                    8,
                    &[&key as *const Guid as u64, addr_of_mut!(value) as u64,]
                ),
                S_OK
            );
            assert_eq!(value, expected);
        }
        assert_eq!(call(&source, 11, &[]), MF_E_INVALID_STATE_TRANSITION);
        assert_eq!(start(&source, &get(&a, 8), 0), E_INVALIDARG);
        assert_eq!(call(&pd, 36, &[0]), S_OK);
        assert_eq!(call(&pd, 36, &[1]), S_OK);
        assert_eq!(
            start(&source, &pd, 0),
            MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED
        );
        descriptor(&get(&source, 8), 0, true);
        assert_eq!(call(&source, 12, &[]), S_OK);
        assert_eq!(call(&source, 12, &[]), MF_E_SHUTDOWN);
        for member in [a, b] {
            assert_eq!(read_u32(member.as_ptr(), 7), Err(MF_E_SHUTDOWN));
        }
    }
}

#[test]
fn merged_events_preserve_tokens_pcm_bytes_and_single_end_of_presentation() {
    let _platform = TestPlatform::start();
    unsafe {
        let source = aggregate(&[&wave(0x43, 4), &wave(0x97, 4)]);
        let pd = get(&source, 8);
        assert_eq!(start(&source, &pd, 0), S_OK);
        let streams = announcements(&source, ME_NEW_STREAM);
        next(&source, ME_SOURCE_STARTED);
        assert_eq!(call(&source, 11, &[]), S_OK);
        next(&source, ME_SOURCE_PAUSED);
        for stream in &streams {
            next(stream, ME_STREAM_STARTED);
            next(stream, ME_STREAM_PAUSED);
        }
        assert_eq!(start(&source, &pd, 1250), S_OK);
        let updated = announcements(&source, ME_UPDATED_STREAM);
        next(&source, ME_SOURCE_SEEKED);
        for (i, stream) in streams.iter().enumerate() {
            assert_eq!(updated[i].as_ptr(), stream.as_ptr());
            next(stream, ME_STREAM_SEEKED);
            let token = collection();
            assert_eq!(call(stream, 9, &[token.as_ptr() as u64]), S_OK);
            let sample = value(&next(stream, ME_MEDIA_SAMPLE));
            let token_key = guid("8294da66-f328-4805-b551-00deb4c57a61");
            let received = receive_com(|out| {
                call(
                    &sample,
                    17,
                    &[
                        &token_key as *const Guid as u64,
                        &IID_IUnknown as *const Guid as u64,
                        out as u64,
                    ],
                )
            })
            .unwrap();
            assert_eq!(received.as_ptr(), token.as_ptr());
            let buffer = get(&sample, 41);
            let mut bytes = null_mut::<u8>();
            let mut len = 0u32;
            assert_eq!(
                call(
                    &buffer,
                    3,
                    &[addr_of_mut!(bytes) as u64, 0, addr_of_mut!(len) as u64]
                ),
                S_OK
            );
            assert_eq!(len, 6);
            let data = std::slice::from_raw_parts(bytes, len as usize).to_vec();
            assert_eq!(call(&buffer, 4, &[]), S_OK);
            assert_eq!(data, vec![[0x43, 0x97][i]; 6]);
            assert_eq!(call(stream, 9, &[0]), S_OK);
            next(stream, ME_END_OF_STREAM);
            assert_eq!(call(stream, 9, &[0]), MF_E_END_OF_STREAM);
            if i == 0 {
                let mut out = null_mut::<c_void>();
                assert_eq!(
                    call(&source, 3, &[1, addr_of_mut!(out) as u64]),
                    MF_E_NO_EVENTS_AVAILABLE
                );
            }
        }
        next(&source, ME_END_OF_PRESENTATION);
        assert_eq!(call(&source, 10, &[]), S_OK);
        next(&source, ME_SOURCE_STOPPED);
        for stream in &streams {
            next(stream, ME_STREAM_STOPPED);
        }
        assert_eq!(call(&source, 12, &[]), S_OK);
        for stream in &streams {
            assert_eq!(call(stream, 9, &[0]), MF_E_SHUTDOWN);
        }
    }
}

#[test]
fn failed_member_start_rolls_back_then_selected_subset_can_restart() {
    let _platform = TestPlatform::start();
    unsafe {
        let source = aggregate(&[&wave(1, 8), &wave(2, 2)]);
        let pd = get(&source, 8);
        assert_eq!(start(&source, &pd, 5000), MF_E_INVALID_POSITION);
        assert_eq!(call(&pd, 36, &[1]), S_OK);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let result = start(&source, &pd, 5000);
            if result == MF_E_NOTACCEPTING && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            assert_eq!(result, S_OK);
            break;
        }
        let stream = value(&next(&source, ME_NEW_STREAM));
        assert_eq!(read_u32(get(&stream, 8).as_ptr(), 33).unwrap(), 1);
        next(&source, ME_SOURCE_STARTED);
        assert_eq!(call(&source, 12, &[]), S_OK);
    }
}
