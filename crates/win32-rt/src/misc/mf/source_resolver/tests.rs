//! MF factory, resolver and native audio source integration tests.

mod elementary;
mod movie;
mod direct;

use super::*;
use crate::com::{com_call_slot_raw, register_vtable};
use crate::misc::mf::{
    MFCreatePresentationDescriptorFromASFProfile, MFCreateSourceResolver, MFGetSupportedMimeTypes,
    MFGetSupportedSchemes, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mferror::{MF_E_INVALID_FILE_FORMAT, MF_E_INVALID_POSITION};
use crate::misc::mfplat::{
    MFCreateMFByteStreamOnStream, MFCreateMediaType, MFCreatePresentationDescriptor,
    MFCreateStreamDescriptor, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::mfreadwrite::{
    MFAudioFormat_PCM, MFCreateSourceReaderFromByteStream, MFCreateSourceReaderFromURL,
    MFMediaType_Audio,
};
use crate::misc::ole32::{memory_stream, PropVariantClear};
use crate::misc::{mfasfsrcsnk as asf, mfmp4srcsnk as mp4};
use std::ptr::null;
use std::sync::mpsc;
use std::time::Duration;

pub(super) unsafe fn byte_stream(bytes: &[u8]) -> ComPtr {
    let stream = ComPtr::from_raw(memory_stream(bytes)).unwrap();
    receive_com(|out| MFCreateMFByteStreamOnStream(stream.as_ptr(), out)).unwrap()
}

pub(super) fn wave() -> Vec<u8> {
    // Four 16-bit frames at 8 kHz, plus an odd-sized ancillary RIFF chunk.
    let mut bytes = b"RIFF\x36\0\0\0WAVEJUNK\x01\0\0\0a\0fmt \x10\0\0\0".to_vec();
    bytes.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0]);
    bytes.extend_from_slice(b"data\x08\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08");
    assert_eq!(bytes.len(), 62);
    bytes
}

#[test]
fn split_sink_exports_share_verified_entry_points_and_signatures() {
    type Factory = unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT;
    type Two = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
    type Four = unsafe extern "win64" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT;
    let factories: &[(&str, Factory, Guid)] = &[
        (
            "MFCreateASFContentInfo",
            asf::MFCreateASFContentInfo,
            asf::IID_IMFASFContentInfo,
        ),
        (
            "MFCreateASFIndexer",
            asf::MFCreateASFIndexer,
            asf::IID_IMFASFIndexer,
        ),
        (
            "MFCreateASFMultiplexer",
            asf::MFCreateASFMultiplexer,
            asf::IID_IMFASFMultiplexer,
        ),
        (
            "MFCreateASFProfile",
            asf::MFCreateASFProfile,
            asf::IID_IMFASFProfile,
        ),
        (
            "MFCreateASFSplitter",
            asf::MFCreateASFSplitter,
            asf::IID_IMFASFSplitter,
        ),
    ];
    let two: &[(&str, Two)] = &[
        ("MFCreateASFMediaSink", asf::MFCreateASFMediaSink),
        (
            "MFCreateASFProfileFromPresentationDescriptor",
            asf::MFCreateASFProfileFromPresentationDescriptor,
        ),
        ("MFCreateMP3MediaSink", mp4::MFCreateMP3MediaSink),
        (
            "MFCreatePresentationDescriptorFromASFProfile",
            MFCreatePresentationDescriptorFromASFProfile,
        ),
    ];
    let four: &[(&str, Four)] = &[
        ("MFCreate3GPMediaSink", mp4::MFCreate3GPMediaSink),
        ("MFCreateFMPEG4MediaSink", mp4::MFCreateFMPEG4MediaSink),
        ("MFCreateMPEG4MediaSink", mp4::MFCreateMPEG4MediaSink),
    ];
    unsafe {
        for &(name, factory, iid) in factories {
            assert_eq!(crate::lookup("mf.dll", name), Some(factory as *const ()));
            assert_eq!(factory(null_mut()), E_POINTER);
            let mut buf = [0xa5u8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(factory(out), S_OK);
            let obj = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let iface = obj.query_interface(&iid).unwrap();
            assert_eq!(iface.as_ptr(), obj.as_ptr());
            assert_eq!((buf[0], buf[9]), (0xa5, 0xa5));
        }
        for &(name, factory) in two {
            assert_eq!(crate::lookup("mf.dll", name), Some(factory as *const ()));
            assert_eq!(factory(null_mut(), null_mut()), E_POINTER);
        }
        for &(name, factory) in four {
            assert_eq!(crate::lookup("mf.dll", name), Some(factory as *const ()));
            assert_eq!(
                factory(null_mut(), null_mut(), null_mut(), null_mut()),
                E_POINTER
            );
        }
    }
}

#[test]
fn asf_descriptor_roundtrip_keeps_stream_id_and_media_type() {
    unsafe {
        let mt = receive_com(|out| MFCreateMediaType(out)).unwrap();
        for (key, value) in [
            (&MF_MT_MAJOR_TYPE, &MFMediaType_Audio),
            (&MF_MT_SUBTYPE, &MFAudioFormat_PCM),
        ] {
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    24,
                    key as *const Guid as u64,
                    value as *const Guid as u64,
                    0
                ),
                S_OK
            );
        }
        let sd = receive_com(|p| MFCreateStreamDescriptor(57, 1, &mt.as_ptr(), p)).unwrap();
        let original = receive_com(|p| MFCreatePresentationDescriptor(1, &sd.as_ptr(), p)).unwrap();
        let profile = receive_com(|p| {
            asf::MFCreateASFProfileFromPresentationDescriptor(original.as_ptr(), p)
        })
        .unwrap();
        let pd = receive_com(|p| MFCreatePresentationDescriptorFromASFProfile(profile.as_ptr(), p))
            .unwrap();
        drop(profile);
        drop(original);
        let mut selected = 0i32;
        let stream = receive_com(|p| {
            com_call_slot(
                pd.as_ptr(),
                34,
                0,
                (&mut selected as *mut i32) as u64,
                p as u64,
            )
        })
        .unwrap();
        let mut id = 0u32;
        assert_eq!(
            com_call_slot(stream.as_ptr(), 33, (&mut id as *mut u32) as u64, 0, 0),
            S_OK
        );
        assert_eq!(id, 57);
        let handler = receive_com(|p| com_call_slot(stream.as_ptr(), 34, p as u64, 0, 0)).unwrap();
        let current = receive_com(|p| com_call_slot(handler.as_ptr(), 7, p as u64, 0, 0)).unwrap();
        let mut subtype = Guid::ZERO;
        assert_eq!(
            com_call_slot(
                current.as_ptr(),
                10,
                &MF_MT_SUBTYPE as *const Guid as u64,
                (&mut subtype as *mut Guid) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(subtype, MFAudioFormat_PCM);

        // A second stream with the same number must not overwrite the first.
        let streams = [sd.as_ptr(), sd.as_ptr()];
        let duplicate =
            receive_com(|p| MFCreatePresentationDescriptor(2, streams.as_ptr(), p)).unwrap();
        let mut failed = 1usize as *mut c_void;
        assert_eq!(
            asf::MFCreateASFProfileFromPresentationDescriptor(duplicate.as_ptr(), &mut failed),
            crate::misc::mferror::MF_E_INVALIDSTREAMNUMBER
        );
        assert!(failed.is_null());
    }
}

#[test]
fn native_handler_lists_are_cotaskmem_vectors_and_accept_unaligned_outputs() {
    type List = unsafe extern "win64" fn(*mut u8) -> HRESULT;
    let cases: &[(&str, List, &[&str])] = &[
        ("MFGetSupportedSchemes", MFGetSupportedSchemes, &["file:"]),
        (
            "MFGetSupportedMimeTypes",
            MFGetSupportedMimeTypes,
            &[
                "audio/wav",
                "audio/x-wav",
                "audio/mpeg",
                "audio/mp3",
                "audio/aac",
                "audio/aacp",
                "video/x-msvideo",
                "video/x-ms-asf",
                "audio/mp4",
                "video/mp4",
                "audio/3gpp",
                "video/3gpp",
            ],
        ),
    ];
    for &(name, fun, expected) in cases {
        assert_eq!(crate::lookup("mf.dll", name), Some(fun as *const ()));
        let mut storage = [0xacu8; 26];
        unsafe {
            assert_eq!(fun(null_mut()), E_POINTER);
            let pv = storage.as_mut_ptr().add(1);
            assert_eq!(fun(pv), S_OK);
            assert_eq!(pv.cast::<u16>().read_unaligned(), 0x101f);
            assert_eq!(
                pv.add(8).cast::<u32>().read_unaligned() as usize,
                expected.len()
            );
            let items = pv.add(16).cast::<*const *const u16>().read_unaligned();
            for (i, &value) in expected.iter().enumerate() {
                let units = wide_vec_unaligned(items.add(i).read_unaligned());
                assert_eq!(String::from_utf16(&units).unwrap(), value);
            }
            assert_eq!(PropVariantClear(pv), S_OK);
            assert_eq!((storage[0], storage[25]), (0xac, 0xac));
        }
    }
}

#[test]
fn invalid_resolver_inputs_preserve_position_and_never_create_a_source() {
    unsafe {
        let mut truncated = wave();
        truncated.pop();
        let bs = byte_stream(&truncated);
        assert_eq!(com_call_slot(bs.as_ptr(), 7, 5, 0, 0), S_OK);
        let resolver = receive_com(|out| MFCreateSourceResolver(out)).unwrap();
        assert_eq!(
            crate::lookup("mf.dll", "MFCreateSourceResolver"),
            Some(MFCreateSourceResolver as *const ())
        );
        assert_eq!(
            crate::lookup("mfplat.dll", "MFCreateSourceResolver"),
            Some(MFCreateSourceResolver as *const ())
        );
        assert!(resolver.query_interface(&IID_RESOLVER).is_ok());
        let mut output = 1usize as *mut c_void;
        let mut kind = 99u32;
        let call = |flags: u32, kind: *mut u32, out: *mut *mut c_void| {
            com_call_slot_raw(
                resolver.as_ptr(),
                4,
                &[
                    bs.as_usize() as u64,
                    0,
                    flags as u64,
                    0,
                    kind as u64,
                    out as u64,
                ],
            )
            .unwrap() as HRESULT
        };
        assert_eq!(call(RESOLVE_SOURCE, null_mut(), &mut output), E_POINTER);
        assert_eq!(
            call(
                RESOLVE_SOURCE | IGNORE_EXTENSION | KEEP_ALIVE,
                &mut kind,
                &mut output
            ),
            MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS
        );
        assert_eq!(
            call(RESOLVE_SOURCE | KEEP_ALIVE, &mut kind, &mut output),
            MF_E_INVALID_FILE_FORMAT
        );
        assert_eq!(kind, OBJECT_INVALID);
        assert!(output.is_null());
        let mut pos = 0u64;
        assert_eq!(
            com_call_slot(bs.as_ptr(), 6, (&mut pos as *mut u64) as u64, 0, 0),
            S_OK
        );
        assert_eq!(pos, 5);
        for text in ["https://example.invalid/test.wav", "file://remote/test.wav"] {
            let url: Vec<_> = text.encode_utf16().chain([0]).collect();
            assert_eq!(
                MFCreateSourceReaderFromURL(url.as_ptr(), null_mut(), &mut output),
                MF_E_UNSUPPORTED_SCHEME
            );
            assert!(output.is_null());
        }
        assert_eq!(
            MFCreateSourceReaderFromURL(null(), null_mut(), &mut output),
            E_POINTER
        );
        assert_eq!(
            MFCreateSourceReaderFromByteStream(null_mut(), null_mut(), &mut output),
            E_POINTER
        );
        let junk = byte_stream(b"not a RIFF file");
        assert_eq!(
            MFCreateSourceReaderFromByteStream(junk.as_ptr(), null_mut(), &mut output),
            MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        );
    }
}

unsafe fn read(reader: &ComPtr) -> (u32, i64, Option<ComPtr>) {
    let mut flags = u32::MAX;
    let mut actual = u32::MAX;
    let mut time = -1i64;
    let mut out = null_mut::<c_void>();
    let hr = com_call_slot_raw(
        reader.as_ptr(),
        9,
        &[
            source_reader::MF_SOURCE_READER_FIRST_AUDIO_STREAM as u64,
            0,
            (&mut actual as *mut u32) as u64,
            (&mut flags as *mut u32) as u64,
            (&mut time as *mut i64) as u64,
            (&mut out as *mut *mut c_void) as u64,
        ],
    )
    .unwrap() as HRESULT;
    assert_eq!(hr, S_OK);
    assert_eq!(actual, 0);
    (flags, time, ComPtr::from_raw(out))
}

unsafe fn verify_sample(sample: ComPtr, payload: &[u8], duration: i64) {
    let mut result = 0i64;
    assert_eq!(
        com_call_slot(sample.as_ptr(), 37, (&mut result as *mut i64) as u64, 0, 0),
        S_OK
    );
    assert_eq!(result, duration);
    let buffer = receive_com(|p| com_call_slot(sample.as_ptr(), 41, p as u64, 0, 0)).unwrap();
    let mut data = null_mut::<u8>();
    let mut length = 0u32;
    assert_eq!(
        com_call_slot(
            buffer.as_ptr(),
            3,
            (&mut data as *mut *mut u8) as u64,
            0,
            (&mut length as *mut u32) as u64
        ),
        S_OK
    );
    assert_eq!(length as usize, payload.len());
    assert_eq!(std::slice::from_raw_parts(data, length as usize), payload);
    assert_eq!(com_call_slot(buffer.as_ptr(), 4, 0, 0, 0), S_OK);
}

#[test]
fn seekable_pcm_source_reader_returns_exact_samples_eos_and_seek() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let bytes = wave();
        let bs = byte_stream(&bytes);
        assert_eq!(
            crate::lookup("mfreadwrite.dll", "MFCreateSourceReaderFromByteStream"),
            Some(MFCreateSourceReaderFromByteStream as *const ())
        );
        let mut storage = [0x6bu8; 10];
        let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            MFCreateSourceReaderFromByteStream(bs.as_ptr(), null_mut(), out),
            S_OK
        );
        let reader = ComPtr::from_raw(out.read_unaligned()).unwrap();
        assert_eq!((storage[0], storage[9]), (0x6b, 0x6b));
        let duration_key = guid("6c990d33-bb8e-477a-8598-0d5d96fcd88a");
        let mut duration = [0u8; 24];
        assert_eq!(
            com_call_slot(
                reader.as_ptr(),
                12,
                u32::MAX as u64,
                &duration_key as *const Guid as u64,
                duration.as_mut_ptr() as u64
            ),
            S_OK
        );
        assert_eq!(duration[0], 21); // VT_UI8
        assert_eq!(
            u64::from_le_bytes(duration[8..16].try_into().unwrap()),
            5000
        );

        let (flags, time, sample) = read(&reader);
        assert_eq!((flags, time), (0, 0));
        verify_sample(sample.unwrap(), &bytes[54..], 5000);
        let (flags, _, sample) = read(&reader);
        assert_eq!(flags, source_reader::MF_SOURCE_READERF_ENDOFSTREAM);
        assert!(sample.is_none());

        let mut position = [0u8; 25];
        position[1] = 20; // VT_I8
        let seek = |fmt: &Guid, ticks: i64, bytes: &mut [u8]| {
            bytes[9..17].copy_from_slice(&ticks.to_le_bytes());
            com_call_slot(
                reader.as_ptr(),
                8,
                fmt as *const Guid as u64,
                bytes.as_ptr().add(1) as u64,
                0,
            )
        };
        assert_eq!(
            seek(&duration_key, 0, &mut position),
            MF_E_UNSUPPORTED_TIME_FORMAT
        );
        assert_eq!(seek(&Guid::ZERO, -1, &mut position), MF_E_INVALID_POSITION);
        assert_eq!(seek(&Guid::ZERO, 2500, &mut position), S_OK);
        let (flags, time, sample) = read(&reader);
        assert_eq!((flags, time), (0, 2500));
        verify_sample(sample.unwrap(), &bytes[58..], 2500);
        drop(reader);
        // Closing the adapter cancels pending I/O. IStream itself has no Close.
        let mut pos = 0u64;
        assert_eq!(
            com_call_slot(bs.as_ptr(), 6, (&mut pos as *mut u64) as u64, 0, 0),
            S_OK
        );
        assert_eq!(pos, bytes.len() as u64);
    }
}

#[test]
fn local_file_url_and_windows_path_deliver_same_payload() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    let tmp = std::env::temp_dir();
    let unique = format!(
        "mf-wave-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let root = tmp.join(&unique);
    std::fs::create_dir(&root).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("test.wav"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let bytes = wave();
    std::fs::write(root.join("test.wav"), &bytes).unwrap();
    let _mount = crate::path::tests::scoped_mount_for_test(&format!("W:\\{unique}"), &root);
    assert_eq!(
        crate::lookup("mfreadwrite.dll", "MFCreateSourceReaderFromURL"),
        Some(MFCreateSourceReaderFromURL as *const ())
    );
    for name in [
        format!("W:\\{unique}\\test.wav"),
        format!("file:///W:/{unique}/test.wav"),
    ] {
        let mut url = vec![0x55u8];
        for unit in name.encode_utf16().chain([0]) {
            url.extend_from_slice(&unit.to_le_bytes());
        }
        unsafe {
            let reader = receive_com(|out| {
                MFCreateSourceReaderFromURL(url.as_ptr().add(1).cast(), null_mut(), out)
            })
            .unwrap();
            let (flags, time, sample) = read(&reader);
            assert_eq!((flags, time), (0, 0));
            verify_sample(sample.unwrap(), &bytes[54..], 5000);
        }
    }
}

type Callback = ComObj<mpsc::Sender<ComPtr>>;

unsafe extern "win64" fn callback_query(
    this: *mut Callback,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn callback_params(
    _this: *mut Callback,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn callback_invoke(this: *mut Callback, result: *mut c_void) -> HRESULT {
    let Some(result) = ComPtr::retain(result) else {
        return E_POINTER;
    };
    Callback::inner(this)
        .send(result)
        .map_or(E_UNEXPECTED, |_| S_OK)
}

pub(super) unsafe fn make_callback() -> (ComPtr, mpsc::Receiver<ComPtr>) {
    let (sender, receiver) = mpsc::channel();
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let table = VTABLE.get_or_init(|| {
        register_vtable([
            callback_query as *const () as usize,
            com_add_ref::<mpsc::Sender<ComPtr>> as *const () as usize,
            com_release::<mpsc::Sender<ComPtr>> as *const () as usize,
            callback_params as *const () as usize,
            callback_invoke as *const () as usize,
        ])
    });
    let callback = Callback::new(table.as_ptr(), sender);
    (ComPtr::from_raw(callback.cast()).unwrap(), receiver)
}

#[test]
fn async_byte_stream_uses_caller_state_and_rejects_foreign_or_replayed_end() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let resolver = receive_com(|p| MFCreateSourceResolver(p)).unwrap();
        let wrong = receive_com(|p| MFCreateSourceResolver(p)).unwrap();
        let bs = byte_stream(&wave());
        let (callback, receiver) = make_callback();
        let mut cookie = null_mut::<c_void>();
        let hr = com_call_slot_raw(
            resolver.as_ptr(),
            7,
            &[
                bs.as_usize() as u64,
                0,
                RESOLVE_SOURCE as u64,
                0,
                (&mut cookie as *mut *mut c_void) as u64,
                callback.as_ptr() as u64,
                resolver.as_usize() as u64,
            ],
        )
        .unwrap() as HRESULT;
        drop(callback);
        assert_eq!(hr, S_OK);
        let cookie = ComPtr::from_raw(cookie).unwrap();
        let result = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            com_call_slot_raw(result.as_ptr(), 7, &[]),
            Some(resolver.as_usize() as u64)
        );
        let mut kind = OBJECT_INVALID;
        let mut out = null_mut::<c_void>();
        let end = |object: &ComPtr, slot: usize, kind: *mut u32, out: *mut *mut c_void| {
            com_call_slot(
                object.as_ptr(),
                slot,
                result.as_usize() as u64,
                kind as u64,
                out as u64,
            )
        };
        assert_eq!(end(&wrong, 8, &mut kind, &mut out), E_UNEXPECTED);
        assert_eq!(end(&resolver, 6, &mut kind, &mut out), E_UNEXPECTED);
        assert_eq!(end(&resolver, 8, &mut kind, &mut out), S_OK);
        let source = ComPtr::from_raw(out).unwrap();
        assert_eq!(kind, OBJECT_SOURCE);
        assert!(source.query_interface(&IID_IMFMediaSource).is_ok());
        assert_eq!(end(&resolver, 8, &mut kind, &mut out), E_UNEXPECTED);
        assert_eq!(
            com_call_slot(wrong.as_ptr(), 9, cookie.as_usize() as u64, 0, 0),
            E_UNEXPECTED
        );
        assert_eq!(
            com_call_slot(resolver.as_ptr(), 9, cookie.as_usize() as u64, 0, 0),
            MF_E_UNEXPECTED
        );
        assert_eq!(com_call_slot(source.as_ptr(), 12, 0, 0, 0), S_OK);
    }
}
