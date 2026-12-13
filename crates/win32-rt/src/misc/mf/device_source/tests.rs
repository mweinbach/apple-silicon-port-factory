use super::*;
use crate::com::IID_IUnknown;
use crate::misc::colorcnv::read_mf_sample;
use crate::misc::mf::{
    source_reader::{ME_SOURCE_STARTED, ME_STREAM_STARTED},
    IID_IMFMediaSource, ME_MEDIA_SAMPLE, ME_NEW_STREAM, ME_SOURCE_STOPPED, ME_STREAM_STOPPED,
    ME_UPDATED_STREAM,
};
use crate::misc::mferror::{
    MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_SHUTDOWN,
};
use crate::misc::mfplat::{
    IID_IMFShutdown, MFCreateAttributes, MFShutdown, MFStartup, MF_EVENT_FLAG_NO_WAIT,
    MF_E_INVALIDREQUEST, MF_E_NO_EVENTS_AVAILABLE, MF_VERSION,
};
use crate::misc::ole32::CoTaskMemFree;
use std::time::{Duration, Instant};

unsafe fn attrs() -> ComPtr {
    receive_com(|p| MFCreateAttributes(p, 4)).unwrap()
}
fn key(iid: &Guid) -> u64 {
    iid as *const Guid as u64
}
unsafe fn kind(attrs: Object, value: &Guid) {
    assert_eq!(
        com_call_slot(attrs, 24, key(&SOURCE_TYPE), key(value), 0),
        S_OK
    );
}

#[test]
fn invalid_filter_preserves_outputs_and_video_is_empty() {
    unsafe {
        let store = attrs();
        let p = store.as_ptr();
        let sentinel = 0x1111usize as *mut Object;
        let mut array = sentinel;
        let mut count = 42;
        assert_eq!(
            MFEnumDeviceSources(null_mut(), &mut array, &mut count),
            E_INVALIDARG
        );
        assert_eq!(
            MFEnumDeviceSources(p, &mut array, &mut count),
            MF_E_ATTRIBUTENOTFOUND
        );
        kind(p, &SOURCE_TYPE);
        assert_eq!(MFEnumDeviceSources(p, &mut array, &mut count), E_INVALIDARG);
        assert_eq!((array, count), (sentinel, 42));
        kind(p, &VIDEO);
        assert_eq!(MFEnumDeviceSources(p, &mut array, &mut count), S_OK);
        assert_eq!((array, count), (null_mut(), 0));
        let mut source = p;
        assert_eq!(MFCreateDeviceSource(p, &mut source), MF_E_ATTRIBUTENOTFOUND);
        assert!(source.is_null());
        set_string(p, &VIDEO_LINK, "unavailable-camera").unwrap();
        assert_eq!(
            MFCreateDeviceSource(p, &mut source),
            MF_E_NO_CAPTURE_DEVICES_AVAILABLE
        );
        kind(p, &AUDIO);
        assert_eq!(com_call_slot(p, 21, key(&ROLE), 3, 0), S_OK);
        assert_eq!(MFCreateDeviceSourceActivate(p, &mut source), E_INVALIDARG);
        assert_eq!(com_call_slot(p, 21, key(&ROLE), 2, 0), S_OK);
        set_string(p, &ENDPOINT_ID, "sample").unwrap();
        assert_eq!(MFCreateDeviceSource(p, &mut source), E_INVALIDARG);
    }
}

#[test]
fn activation_matches_mmdevice_and_releases_cached_instance() {
    let _audio = crate::audio::audio_test_lock();
    unsafe {
        let store = attrs();
        let p = store.as_ptr();
        kind(p, &AUDIO);
        let mut array = null_mut();
        let mut count = u32::MAX;
        assert_eq!(MFEnumDeviceSources(p, &mut array, &mut count), S_OK);
        let endpoints = crate::audio::mmdevapi::capture_endpoints();
        assert_eq!(count as usize, endpoints.len());
        let list: Vec<_> = (0..count as usize)
            .map(|i| ComPtr::from_raw(array.add(i).read_unaligned()).unwrap())
            .collect();
        CoTaskMemFree(array.cast());
        for (act, ep) in list.iter().zip(&endpoints) {
            assert_eq!(source_type(act.as_ptr()), Ok(AUDIO));
            assert_eq!(
                get_string(act.as_ptr(), &ENDPOINT_ID),
                Ok(Some(ep.id.clone()))
            );
            assert_eq!(
                get_string(act.as_ptr(), &FRIENDLY_NAME),
                Ok(Some(ep.friendly_name()))
            );
            assert_eq!(role(act.as_ptr()), Ok(None));
            assert!(get_string(act.as_ptr(), &AUDIO_LINK)
                .unwrap()
                .unwrap()
                .contains(&ep.id));
        }
        assert_eq!(com_call_slot(p, 21, key(&ROLE), 2, 0), S_OK);
        assert_eq!(MFEnumDeviceSources(p, &mut array, &mut count), S_OK);
        if endpoints.is_empty() {
            assert_eq!(count, 0);
            return;
        }
        assert_eq!(count, 1);
        let role_item = ComPtr::from_raw(array.read_unaligned()).unwrap();
        CoTaskMemFree(array.cast());
        assert_eq!(role(role_item.as_ptr()), Ok(Some(2)));
        let activation = receive_com(|out| MFCreateDeviceSourceActivate(p, out)).unwrap();
        let open = || {
            receive_com(|out| {
                com_call_slot(
                    activation.as_ptr(),
                    33,
                    key(&IID_IMFMediaSource),
                    out as u64,
                    0,
                )
            })
            .unwrap()
        };
        let first = open();
        assert_eq!(first.as_ptr(), open().as_ptr());
        let shutdown = first.query_interface(&IID_IMFShutdown).unwrap();
        let mut status = 42u32;
        assert_eq!(
            com_call_slot(shutdown.as_ptr(), 4, &mut status as *mut _ as u64, 0, 0),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(status, 42);
        assert_eq!(com_call_slot(activation.as_ptr(), 34, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(shutdown.as_ptr(), 4, &mut status as *mut _ as u64, 0, 0),
            S_OK
        );
        assert_eq!(status, 1);
        assert_eq!(
            com_call_slot(first.as_ptr(), 7, &mut status as *mut _ as u64, 0, 0),
            MF_E_SHUTDOWN
        );
        let second = open();
        assert_ne!(second.as_ptr(), first.as_ptr());
        assert_eq!(com_call_slot(activation.as_ptr(), 35, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(second.as_ptr(), 7, &mut status as *mut _ as u64, 0, 0),
            S_OK
        );
        assert_eq!(status, 0x81);
        assert_eq!(com_call_slot(second.as_ptr(), 12, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(p, 19, key(&ROLE), 0, 0), S_OK);
        set_string(p, &ENDPOINT_ID, "missing-input").unwrap();
        let mut missing = p;
        assert_eq!(MFCreateDeviceSource(p, &mut missing), MF_E_NOT_FOUND);
        assert!(missing.is_null());
        set_string(p, &ENDPOINT_ID, &endpoints[0].id).unwrap();
        let selected = receive_com(|out| MFCreateDeviceSource(p, out)).unwrap();
        assert_eq!(com_call_slot(selected.as_ptr(), 12, 0, 0, 0), S_OK);
    }
}

unsafe fn next_event(obj: &ComPtr, expected: u32) -> ComPtr {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let mut event = null_mut();
        let hr = com_call_slot(
            obj.as_ptr(),
            3,
            MF_EVENT_FLAG_NO_WAIT as u64,
            &mut event as *mut _ as u64,
            0,
        );
        if hr == MF_E_NO_EVENTS_AVAILABLE && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        assert_eq!(hr, S_OK, "waiting for event {expected}");
        let result = ComPtr::from_raw(event).unwrap();
        let mut kind = 0u32;
        let mut status = 0i32;
        assert_eq!(
            com_call_slot(event, 33, &mut kind as *mut _ as u64, 0, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(event, 35, &mut status as *mut _ as u64, 0, 0),
            S_OK
        );
        assert_eq!((kind, status), (expected, S_OK));
        return result;
    }
}

unsafe fn next_object(obj: &ComPtr, expected: u32) -> ComPtr {
    let event = next_event(obj, expected);
    let mut pv = [0u8; 24];
    assert_eq!(
        com_call_slot(event.as_ptr(), 36, pv.as_mut_ptr() as u64, 0, 0),
        S_OK
    );
    assert_eq!(pv[0], 13); // VT_UNKNOWN
    ComPtr::from_raw(pv.as_ptr().add(8).cast::<Object>().read_unaligned()).unwrap()
}

struct Platform;
impl Drop for Platform {
    fn drop(&mut self) {
        unsafe {
            MFShutdown();
        }
    }
}

#[test]
fn null_wasapi_packets_are_paced_and_keep_request_tokens() {
    let _audio = crate::audio::audio_test_lock();
    unsafe {
        assert_eq!(MFStartup(MF_VERSION, 0), S_OK);
        let _platform = Platform;
        let ep = Arc::new(AudioEndpoint::new_capture(
            crate::audio::backend::null_capture_device(),
        ));
        let format = ep.mix_format();
        let source = source::create(ep).unwrap();
        let pd = receive_com(|p| com_call_slot(source.as_ptr(), 8, p as u64, 0, 0)).unwrap();
        let position = [0u8; 24]; // VT_EMPTY
        let start = || {
            com_call_slot(
                source.as_ptr(),
                9,
                pd.as_usize() as u64,
                0,
                position.as_ptr() as u64,
            )
        };
        assert_eq!(com_call_slot(pd.as_ptr(), 36, 0, 0, 0), S_OK);
        assert_eq!(start(), MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
        assert_eq!(com_call_slot(pd.as_ptr(), 35, 0, 0, 0), S_OK);
        let when = Instant::now();
        assert_eq!(start(), S_OK);
        let stream = next_object(&source, ME_NEW_STREAM);
        next_event(&source, ME_SOURCE_STARTED);
        next_event(&stream, ME_STREAM_STARTED);
        let parent = receive_com(|p| com_call_slot(stream.as_ptr(), 7, p as u64, 0, 0)).unwrap();
        assert_eq!(parent.as_ptr(), source.as_ptr());
        let tokens = [attrs(), attrs()];
        for token in &tokens {
            assert_eq!(
                com_call_slot(stream.as_ptr(), 9, token.as_usize() as u64, 0, 0),
                S_OK
            );
        }
        let mut next = 0;
        for token in &tokens {
            let sample = next_object(&stream, ME_MEDIA_SAMPLE);
            let got = receive_com(|p| {
                com_call_slot(
                    sample.as_ptr(),
                    17,
                    key(&source::packets::TOKEN),
                    key(&IID_IUnknown),
                    p as u64,
                )
            })
            .unwrap();
            assert_eq!(got.as_ptr(), token.as_ptr());
            let (bytes, ts, duration) = read_mf_sample(sample.as_ptr()).unwrap();
            assert!(!bytes.is_empty() && bytes.iter().all(|v| *v == 0));
            assert_eq!(bytes.len() % format.block_align as usize, 0);
            assert_eq!(ts, Some(next));
            let duration = duration.unwrap();
            let expected = (bytes.len() / format.block_align as usize) as i64 * 10_000_000
                / format.rate as i64;
            assert!((duration - expected).abs() <= 1 && duration > 0);
            next += duration;
        }
        assert!(when.elapsed() > Duration::from_millis(1));
        assert_eq!(com_call_slot(source.as_ptr(), 10, 0, 0, 0), S_OK);
        next_event(&stream, ME_STREAM_STOPPED);
        next_event(&source, ME_SOURCE_STOPPED);
        assert_eq!(
            com_call_slot(stream.as_ptr(), 9, 0, 0, 0),
            MF_E_MEDIA_SOURCE_WRONGSTATE
        );
        assert_eq!(start(), S_OK);
        assert_eq!(
            next_object(&source, ME_UPDATED_STREAM).as_ptr(),
            stream.as_ptr()
        );
        next_event(&source, ME_SOURCE_STARTED);
        next_event(&stream, ME_STREAM_STARTED);
        assert_eq!(com_call_slot(stream.as_ptr(), 9, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(source.as_ptr(), 12, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(stream.as_ptr(), 9, 0, 0, 0), MF_E_SHUTDOWN);
        assert_eq!(start(), MF_E_SHUTDOWN);
    }
}
