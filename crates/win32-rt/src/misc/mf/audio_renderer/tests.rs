//! Exercise the registered tables and the actual WASAPI render queue on
//! the in-process null endpoint. No host device is opened by these tests.

use super::*;
use crate::audio::{self, backend, tap};
use crate::misc::mf::{MFCreatePresentationClock, MFGetService};
use crate::misc::mferror::{
    MF_E_INVALIDMEDIATYPE, MF_E_INVALID_TIMESTAMP, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_REVERSE_UNSUPPORTED, MF_E_UNSUPPORTED_RATE,
};
use crate::misc::mfplat::{
    format_helpers::MF_MT_AUDIO_NUM_CHANNELS, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSystemTimeSource,
};
use crate::misc::ole32::CoTaskMemFree;
use std::time::{Duration, Instant};

fn endpoint() -> audio::AudioTestGuard {
    let guard = audio::audio_test_lock();
    backend::force_backend(Some(backend::Backend::Null));
    backend::force_output_devices(Some(vec![backend::null_device()]));
    guard
}

fn ptr<T>(arg: &T) -> u64 {
    arg as *const T as u64
}

fn dst<T>(arg: &mut T) -> u64 {
    arg as *mut T as u64
}

unsafe fn call(obj: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj.as_ptr(), slot, args).unwrap() as HRESULT
}

unsafe fn result(f: impl FnOnce(*mut Object) -> HRESULT) -> ComPtr {
    let mut p = null_mut();
    assert_eq!(f(&mut p), S_OK);
    ComPtr::from_raw(p).unwrap()
}

unsafe fn get(obj: &ComPtr, slot: usize, leading: Option<u64>) -> ComPtr {
    result(|out| match leading {
        Some(arg) => call(obj, slot, &[arg, out as u64]),
        None => call(obj, slot, &[out as u64]),
    })
}

unsafe fn service(sink: &ComPtr, id: &Guid, interface: &Guid) -> ComPtr {
    result(|out| MFGetService(sink.as_ptr(), id, interface, out))
}

unsafe fn mixed(
    obj: &ComPtr,
    slot: usize,
    first: Option<u32>,
    value: f32,
    last: *mut f32,
) -> HRESULT {
    let method = obj
        .as_ptr()
        .cast::<*const usize>()
        .read_unaligned()
        .add(slot)
        .read_unaligned();
    #[cfg(target_arch = "aarch64")]
    {
        let mut xmm = [0u128; 4];
        xmm[if first.is_some() { 2 } else { 1 }] = value.to_bits() as u128;
        crate::call_guest8_xmm(
            method,
            obj.as_ptr() as u64,
            u64::from(first.unwrap_or(0xfeed)),
            0xdead,
            last as u64,
            0,
            0,
            0,
            0,
            xmm,
        )
        .0 as HRESULT
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if let Some(arg) = first {
            let f: unsafe extern "win64" fn(Object, u64, f32, *mut f32) -> HRESULT =
                std::mem::transmute(method);
            f(obj.as_ptr(), arg.into(), value, last)
        } else {
            let f: unsafe extern "win64" fn(Object, f32) -> HRESULT = std::mem::transmute(method);
            f(obj.as_ptr(), value)
        }
    }
}

unsafe fn open() -> (ComPtr, ComPtr, ComPtr) {
    let sink = result(|out| MFCreateAudioRenderer(null_mut(), out));
    let stream = get(&sink, 7, Some(0));
    let handler = get(&stream, 9, None);
    let preferred = get(&handler, 5, Some(0));
    assert_eq!(call(&handler, 3, &[preferred.as_ptr() as u64, 0]), S_OK);
    assert_eq!(call(&handler, 6, &[preferred.as_ptr() as u64]), S_OK);
    let clock_sink = sink.query_interface(&IID_IMFClockStateSink).unwrap();
    (sink, stream, clock_sink)
}

#[test]
fn activation_validates_endpoint_selection_and_caches_shut_down_instance() {
    let _audio = endpoint();
    unsafe {
        let create: unsafe extern "win64" fn(Object, *mut Object) -> HRESULT =
            std::mem::transmute(crate::lookup("mf.dll", "MFCreateAudioRenderer").unwrap());
        let activate: unsafe extern "win64" fn(*mut Object) -> HRESULT =
            std::mem::transmute(crate::lookup("mf.dll", "MFCreateAudioRendererActivate").unwrap());
        assert_eq!(create(null_mut(), null_mut()), E_POINTER);
        assert_eq!(activate(null_mut()), E_POINTER);
        let activation = result(|out| activate(out));
        let id: Vec<u16> = "absent endpoint\0".encode_utf16().collect();
        let mut out = 1usize as Object;
        assert_eq!(
            call(
                &activation,
                25,
                &[ptr(&client::ENDPOINT_ID), id.as_ptr() as u64]
            ),
            S_OK
        );
        assert_eq!(
            create(activation.as_ptr(), &mut out),
            client::MF_E_NO_AUDIO_PLAYBACK_DEVICE
        );
        assert!(out.is_null());
        assert_eq!(
            call(&activation, 21, &[ptr(&client::ENDPOINT_ROLE), 1]),
            S_OK
        );
        assert_eq!(
            call(&activation, 33, &[ptr(&IID_IMFMediaSink), dst(&mut out)]),
            E_INVALIDARG
        );
        assert!(out.is_null());
        assert_eq!(call(&activation, 19, &[ptr(&client::ENDPOINT_ID)]), S_OK);
        assert_eq!(
            call(&activation, 21, &[ptr(&client::STREAM_FLAGS), 8]),
            S_OK
        );
        assert_eq!(create(activation.as_ptr(), &mut out), E_INVALIDARG);
        assert_eq!(call(&activation, 19, &[ptr(&client::STREAM_FLAGS)]), S_OK);
        let sink = get(&activation, 33, Some(ptr(&IID_IMFMediaSink)));
        let mut flags = 0u32;
        assert_eq!(call(&sink, 3, &[dst(&mut flags)]), S_OK);
        assert_eq!(flags, 0x11);
        assert_eq!(call(&activation, 35, &[]), E_NOTIMPL);
        assert_eq!(call(&activation, 34, &[]), S_OK);
        let again = get(&activation, 33, Some(ptr(&IID_IMFMediaSink)));
        assert_eq!(again.as_ptr(), sink.as_ptr());
        assert_eq!(call(&again, 3, &[dst(&mut flags)]), MF_E_SHUTDOWN);
        assert_eq!(call(&activation, 34, &[]), S_OK);
    }
}

#[test]
fn fixed_stream_negotiates_the_endpoint_mix_and_detaches_its_clock() {
    let _audio = endpoint();
    unsafe {
        let sink = result(|out| MFCreateAudioRenderer(null_mut(), out));
        let mut n = 0u32;
        assert_eq!(call(&sink, 6, &[dst(&mut n)]), S_OK);
        assert_eq!(n, 1);
        let mut out = null_mut::<c_void>();
        assert_eq!(call(&sink, 7, &[1, dst(&mut out)]), MF_E_INVALIDINDEX);
        assert_eq!(
            call(&sink, 8, &[1, dst(&mut out)]),
            MF_E_INVALIDSTREAMNUMBER
        );
        assert_eq!(
            call(&sink, 4, &[0, 0, dst(&mut out)]),
            MF_E_STREAMSINKS_FIXED
        );
        assert_eq!(call(&sink, 5, &[0]), MF_E_STREAMSINKS_FIXED);
        let stream = get(&sink, 7, Some(0));
        assert_eq!(stream.as_ptr(), get(&sink, 8, Some(0)).as_ptr());
        assert_eq!(get(&stream, 7, None).as_ptr(), sink.as_ptr());
        assert_eq!(call(&stream, 8, &[dst(&mut n)]), S_OK);
        assert_eq!(n, 0);
        let handler = get(&stream, 9, None);
        assert_eq!(
            handler.as_ptr(),
            stream
                .query_interface(&IID_IMFMediaTypeHandler)
                .unwrap()
                .as_ptr()
        );
        assert_eq!(call(&handler, 7, &[dst(&mut out)]), MF_E_NOT_INITIALIZED);
        assert_eq!(call(&handler, 5, &[1, dst(&mut out)]), MF_E_NO_MORE_TYPES);
        let preferred = get(&handler, 5, Some(0));
        let ty = preferred.as_ptr() as u64;
        assert_eq!(call(&handler, 3, &[ty, 0]), S_OK);
        // The preferred object can be edited by the caller. Do not mistake
        // object identity for a match with the physical layout.
        assert_eq!(
            call(&preferred, 21, &[ptr(&MF_MT_AUDIO_NUM_CHANNELS), 1]),
            S_OK
        );
        assert_eq!(call(&handler, 6, &[ty]), MF_E_INVALIDMEDIATYPE);
        assert_eq!(
            call(&preferred, 21, &[ptr(&MF_MT_AUDIO_NUM_CHANNELS), 2]),
            S_OK
        );
        assert_eq!(call(&handler, 6, &[ty]), S_OK);
        assert_eq!(get(&handler, 7, None).as_ptr(), preferred.as_ptr());
        let clock = result(|out| MFCreatePresentationClock(out));
        assert_eq!(call(&sink, 10, &[dst(&mut out)]), MF_E_NO_CLOCK);
        assert_eq!(
            call(&sink, 9, &[clock.as_ptr() as u64]),
            MF_E_CLOCK_NO_TIME_SOURCE
        );
        let source = result(|out| MFCreateSystemTimeSource(out));
        assert_eq!(call(&clock, 8, &[source.as_ptr() as u64]), S_OK);
        assert_eq!(call(&sink, 9, &[clock.as_ptr() as u64]), S_OK);
        assert_eq!(get(&sink, 10, None).as_ptr(), clock.as_ptr());
        assert_eq!(call(&sink, 11, &[]), S_OK);
        assert_eq!(call(&sink, 11, &[]), MF_E_SHUTDOWN);
        assert_eq!(call(&stream, 12, &[]), MF_E_STREAMSINK_REMOVED);
        assert_eq!(call(&handler, 7, &[dst(&mut out)]), MF_E_STREAMSINK_REMOVED);
    }
}

#[test]
fn session_services_apply_software_gain_policy_and_mixed_float_rates() {
    let _audio = endpoint();
    unsafe {
        let (sink, stream, clock) = open();
        let master = service(&sink, &services::SIMPLE_SERVICE, &services::SIMPLE_VOLUME);
        let channels = service(&stream, &services::STREAM_SERVICE, &services::STREAM_VOLUME);
        let policy = service(&sink, &services::POLICY_SERVICE, &services::AUDIO_POLICY);
        let rate = service(&sink, &services::RATE_SERVICE, &services::RATE_SUPPORT);
        let mut v = -1.0f32;
        assert_eq!(mixed(&master, 3, None, 0.25, null_mut()), S_OK);
        assert_eq!(mixed(&master, 3, None, f32::NAN, null_mut()), E_INVALIDARG);
        assert_eq!(call(&master, 4, &[dst(&mut v)]), S_OK);
        assert_eq!(v, 0.25);
        let mut n = 0u32;
        assert_eq!(call(&master, 5, &[1]), S_OK);
        assert_eq!(call(&master, 6, &[dst(&mut n)]), S_OK);
        assert_ne!(n, 0);
        assert_eq!(call(&master, 5, &[0]), S_OK);
        assert_eq!(call(&channels, 3, &[dst(&mut n)]), S_OK);
        assert_eq!(n, 2);
        assert_eq!(mixed(&channels, 4, Some(0), 0.625, null_mut()), S_OK);
        assert_eq!(mixed(&channels, 4, Some(2), 0.5, null_mut()), E_INVALIDARG);
        let mut levels = [0xa5u8; 10];
        let p = levels.as_mut_ptr().add(1).cast::<f32>();
        assert_eq!(call(&channels, 7, &[2, p as u64]), S_OK);
        assert_eq!(p.read_unaligned(), 0.625);
        assert_eq!(p.add(1).read_unaligned(), 1.0);
        p.write_unaligned(0.5);
        p.add(1).write_unaligned(2.0);
        assert_eq!(call(&channels, 6, &[2, p as u64]), E_INVALIDARG);
        assert_eq!(call(&channels, 5, &[0, dst(&mut v)]), S_OK);
        assert_eq!(v, 0.625);
        p.add(1).write_unaligned(0.375);
        assert_eq!(call(&channels, 6, &[2, p as u64]), S_OK);
        assert_eq!(call(&channels, 5, &[1, dst(&mut v)]), S_OK);
        assert_eq!(v, 0.375);
        assert_eq!((levels[0], levels[9]), (0xa5, 0xa5));
        let group = guid("cafedead-1234-4040-baba-1f123456789a");
        let mut actual = Guid::ZERO;
        assert_eq!(call(&policy, 3, &[ptr(&group)]), S_OK);
        assert_eq!(call(&policy, 4, &[dst(&mut actual)]), S_OK);
        assert_eq!(actual, group);
        let name: Vec<u16> = "media queue\0".encode_utf16().collect();
        let mut text = null_mut::<u16>();
        assert_eq!(call(&policy, 5, &[name.as_ptr() as u64]), S_OK);
        assert_eq!(call(&policy, 6, &[dst(&mut text)]), S_OK);
        assert_eq!(crate::strings::from_wide(text), "media queue");
        CoTaskMemFree(text.cast());
        assert_eq!(mixed(&rate, 5, Some(0), 9.5, &mut v), MF_E_UNSUPPORTED_RATE);
        assert_eq!(v, 8.0);
        assert_eq!(
            mixed(&rate, 5, Some(0), -1.0, &mut v),
            MF_E_REVERSE_UNSUPPORTED
        );
        assert_eq!(mixed(&clock, 7, Some(0), 0.5, null_mut()), S_OK);
        assert_eq!(call(&sink, 11, &[]), S_OK);
        assert_eq!(call(&master, 4, &[dst(&mut v)]), MF_E_SHUTDOWN);
    }
}

unsafe fn next_event(stream: &ComPtr, kind: u32, expected: HRESULT) -> ComPtr {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut out = null_mut::<c_void>();
    loop {
        match call(stream, 3, &[1, dst(&mut out)]) {
            MF_E_NO_EVENTS_AVAILABLE if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            hr => {
                assert_eq!(hr, S_OK, "waiting for event {kind}");
                break;
            }
        }
    }
    let event = ComPtr::from_raw(out).unwrap();
    let mut actual = 0u32;
    let mut status = 1i32;
    assert_eq!(call(&event, 33, &[dst(&mut actual)]), S_OK);
    assert_eq!(call(&event, 35, &[dst(&mut status)]), S_OK);
    assert_eq!((actual, status), (kind, expected));
    event
}

unsafe fn sample(data: &[f32]) -> ComPtr {
    let sample = result(|out| MFCreateSample(out));
    let len = std::mem::size_of_val(data);
    let buf = result(|out| MFCreateMemoryBuffer(len as u32, out));
    let mut p = null_mut::<u8>();
    assert_eq!(call(&buf, 3, &[dst(&mut p), 0, 0]), S_OK);
    std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), p, len);
    assert_eq!(call(&buf, 4, &[]), S_OK);
    assert_eq!(call(&buf, 6, &[len as u64]), S_OK);
    assert_eq!(call(&sample, 42, &[buf.as_ptr() as u64]), S_OK);
    sample
}

struct TestTap(std::path::PathBuf);
impl Drop for TestTap {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(tap::sidecar_path(&self.0));
        let _ = std::fs::remove_dir(self.0.parent().unwrap());
    }
}

#[test]
fn stream_writes_interpolated_pcm_to_null_wasapi_and_completes_owned_markers() {
    let _audio = endpoint();
    let dir = std::env::temp_dir().join(format!(
        "mf-render-test-{}-{}",
        std::process::id(),
        crate::kernel32::time::interrupt_time_100ns()
    ));
    std::fs::create_dir(&dir).unwrap();
    let wav = TestTap(dir.join("audio.wav"));
    tap::override_next(Some(wav.0.clone()));
    unsafe {
        let (sink, stream, clock) = open();
        let source = sink
            .query_interface(&IID_IMFPresentationTimeSource)
            .unwrap();
        let empty = result(|out| MFCreateSample(out));
        assert_eq!(call(&stream, 10, &[empty.as_ptr() as u64]), E_INVALIDARG);
        let odd = sample(&[0.5]);
        assert_eq!(call(&odd, 36, &[0]), S_OK);
        assert_eq!(call(&stream, 10, &[odd.as_ptr() as u64]), E_INVALIDARG);
        let pcm = sample(&[0.0, 1.0, 0.5, 0.25, 1.0, -0.5]);
        assert_eq!(
            call(&stream, 10, &[pcm.as_ptr() as u64]),
            MF_E_INVALID_TIMESTAMP
        );
        assert_eq!(call(&pcm, 36, &[0]), S_OK);
        assert_eq!(mixed(&clock, 7, Some(0), 0.5, null_mut()), S_OK);
        next_event(&stream, 304, S_OK);
        assert_eq!(call(&clock, 3, &[0, 0]), S_OK);
        next_event(&stream, 301, S_OK);
        next_event(&stream, 305, S_OK);
        next_event(&stream, 305, S_OK);
        assert_eq!(call(&stream, 10, &[pcm.as_ptr() as u64]), S_OK);
        drop(pcm);
        let context = [19u64, 0x1234, 0]; // VT_UI4
        assert_eq!(call(&stream, 11, &[0, 0, ptr(&context)]), S_OK);
        let marker = next_event(&stream, 306, S_OK);
        let mut received = [0u64; 3];
        assert_eq!(call(&marker, 36, &[dst(&mut received)]), S_OK);
        assert_eq!(received, context);
        let mut pts = -1i64;
        let mut system = -1i64;
        assert_eq!(
            call(&source, 4, &[0, dst(&mut pts), dst(&mut system)]),
            S_OK
        );
        assert!(pts >= 0 && system > 0);
        assert_eq!(call(&clock, 5, &[0]), S_OK);
        next_event(&stream, 303, S_OK);
        let pending = sample(&[0.375, -0.125]);
        assert_eq!(call(&pending, 36, &[0]), S_OK);
        assert_eq!(call(&stream, 10, &[pending.as_ptr() as u64]), S_OK);
        assert_eq!(call(&stream, 11, &[0, 0, ptr(&context)]), S_OK);
        assert_eq!(call(&stream, 12, &[]), S_OK);
        next_event(&stream, 306, 0x8000_4004u32 as HRESULT);
        assert_eq!(call(&clock, 6, &[0]), S_OK);
        next_event(&stream, 301, S_OK);
        next_event(&stream, 305, S_OK);
        next_event(&stream, 305, S_OK);
        // Neither outstanding request has been filled. A seek must not
        // generate a second pair or invalidate these requests.
        assert_eq!(call(&clock, 5, &[0]), S_OK);
        next_event(&stream, 303, S_OK);
        assert_eq!(call(&stream, 12, &[]), S_OK);
        assert_eq!(call(&clock, 3, &[0, 654321]), S_OK);
        next_event(&stream, 301, S_OK);
        assert_eq!(call(&clock, 6, &[0]), S_OK);
        next_event(&stream, 301, S_OK);
        assert_eq!(call(&clock, 4, &[0]), S_OK);
        next_event(&stream, 302, S_OK);
        assert_eq!(call(&sink, 11, &[]), S_OK);
    }
    // The WASAPI tap records bytes accepted by ReleaseBuffer, before any
    // gain control or device callback. Read it back after session teardown.
    let output = std::fs::read(&wav.0).unwrap();
    let expected = [
        0.0f32, 1.0, 0.25, 0.625, 0.5, 0.25, 0.75, -0.125, 1.0, -0.5, 1.0, -0.5,
    ];
    let bytes: Vec<u8> = expected.into_iter().flat_map(f32::to_le_bytes).collect();
    assert_eq!(&output[tap::DATA_OFFSET as usize..], bytes);
}
