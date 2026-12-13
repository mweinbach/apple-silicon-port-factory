//! Exercise each byte-stream plugin from IClassFactory to a real sample.
use super::*;
use crate::com::IID_IClassFactory;
use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
use crate::misc::mfsrcsnk::{
    CLSID_MP3ByteStreamPlugin, CLSID_WAVByteStreamPlugin, DllGetClassObject,
};

unsafe fn handler(class: &Guid) -> ComPtr {
    let factory = receive_com(|out| DllGetClassObject(class, &IID_IClassFactory, out)).unwrap();
    receive_com(|out| {
        com_call_slot(
            factory.as_ptr(),
            3,
            0,
            &asf::IID_IMFByteStreamHandler as *const Guid as u64,
            out as u64,
        )
    })
    .unwrap()
}

pub(super) unsafe fn resolve(class: &Guid, bytes: &[u8]) -> Result<ComPtr, HRESULT> {
    resolve_with(handler(class), handler(class), bytes)
}

unsafe fn resolve_with(owner: ComPtr, wrong: ComPtr, bytes: &[u8]) -> Result<ComPtr, HRESULT> {
    let stream = byte_stream(bytes);
    assert_eq!(com_call_slot(stream.as_ptr(), 7, 1, 0, 0), S_OK);
    let (cb, rx) = make_callback();
    let mut cookie = null_mut::<c_void>();
    let hr = com_call_slot_raw(
        owner.as_ptr(),
        3,
        &[
            stream.as_usize() as u64,
            0,
            RESOLVE_SOURCE as u64,
            0,
            std::ptr::addr_of_mut!(cookie) as u64,
            cb.as_usize() as u64,
            owner.as_usize() as u64,
        ],
    )
    .unwrap() as HRESULT;
    assert_eq!(hr, S_OK);
    let cookie = ComPtr::from_raw(cookie).unwrap();
    drop(cb);
    let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        com_call_slot_raw(result.as_ptr(), 7, &[]),
        Some(owner.as_usize() as u64)
    );
    let mut saved = 0u64;
    assert_eq!(
        com_call_slot(
            stream.as_ptr(),
            6,
            std::ptr::addr_of_mut!(saved) as u64,
            0,
            0
        ),
        S_OK
    );
    assert_eq!(saved, 1);
    let mut kind = u32::MAX;
    let mut object = null_mut::<c_void>();
    let end = |handler: &ComPtr, kind: &mut u32, out: &mut *mut c_void| {
        com_call_slot(
            handler.as_ptr(),
            4,
            result.as_usize() as u64,
            kind as *mut _ as u64,
            out as *mut _ as u64,
        )
    };
    assert_eq!(end(&wrong, &mut kind, &mut object), E_UNEXPECTED);
    let hr = end(&owner, &mut kind, &mut object);
    let value = ComPtr::from_raw(object);
    assert_eq!(end(&owner, &mut kind, &mut object), E_UNEXPECTED);
    assert_eq!(
        com_call_slot(wrong.as_ptr(), 5, cookie.as_usize() as u64, 0, 0),
        E_UNEXPECTED
    );
    if hr < 0 {
        assert_eq!(kind, OBJECT_INVALID);
        assert!(value.is_none());
        return Err(hr);
    }
    assert_eq!(kind, OBJECT_SOURCE);
    Ok(value.unwrap())
}

unsafe fn read_first(source: ComPtr, expected: &[u8], duration: i64) {
    let reader =
        receive_com(|out| MFCreateSourceReaderFromMediaSource(source.as_ptr(), null_mut(), out))
            .unwrap();
    let (flags, time, sample) = read(&reader);
    assert_eq!((flags, time), (0, 0));
    verify_sample(sample.unwrap(), expected, duration);
}

#[test]
fn audio_classes_validate_the_format_restore_the_stream_and_deliver_samples() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let wave = wave();
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        let mp3 = frame.repeat(2);
        let wav_class = &CLSID_WAVByteStreamPlugin;
        let mp3_class = &CLSID_MP3ByteStreamPlugin;
        assert_eq!(
            resolve(wav_class, &mp3).err(),
            Some(MF_E_UNSUPPORTED_BYTESTREAM_TYPE)
        );
        assert_eq!(
            resolve(mp3_class, &wave).err(),
            Some(MF_E_UNSUPPORTED_BYTESTREAM_TYPE)
        );
        read_first(resolve(wav_class, &wave).unwrap(), &wave[54..], 5000);
        read_first(
            resolve(mp3_class, &mp3).unwrap(),
            &frame,
            1152 * 10_000_000 / 44100,
        );
        let create: unsafe extern "win64" fn(*const Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(crate::lookup("mf.dll", "MFCreateMP3ByteStreamPlugin").unwrap());
        let mut bytes = [0xeeu8; 10];
        let ptr = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            create(&IID_IMFMediaSource, ptr),
            crate::types::E_NOINTERFACE
        );
        assert!(ptr.read_unaligned().is_null());
        let mut iid = [0xccu8; 17];
        let unaligned = iid.as_mut_ptr().add(1).cast::<Guid>();
        unaligned.write_unaligned(asf::IID_IMFByteStreamHandler);
        assert_eq!(create(unaligned, ptr), S_OK);
        assert_eq!((bytes[0], bytes[9]), (0xee, 0xee));
        let dynamic = ComPtr::from_raw(ptr.read_unaligned()).unwrap();
        read_first(
            resolve_with(dynamic, handler(mp3_class), &mp3).unwrap(),
            &frame,
            1152 * 10_000_000 / 44100,
        );
        let mut size = [0u8; 9];
        let wav = handler(wav_class);
        let mp3 = handler(mp3_class);
        let out = size.as_mut_ptr().add(1).cast::<u64>();
        out.write_unaligned(17);
        assert_eq!(com_call_slot(mp3.as_ptr(), 6, out as u64, 0, 0), E_NOTIMPL);
        assert_eq!(out.read_unaligned(), 17);
        assert_eq!(com_call_slot(wav.as_ptr(), 6, out as u64, 0, 0), S_OK);
        assert_eq!(out.read_unaligned(), u32::MAX as u64 + 8);
    }
}

fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut bytes = id.to_vec();
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    if payload.len() % 2 != 0 {
        bytes.push(0);
    }
    bytes
}

fn avi_pcm() -> Vec<u8> {
    let w = wave();
    let mut main = [0u8; 56];
    main[24] = 1;
    let mut info = [0u8; 56];
    info[..4].copy_from_slice(b"auds");
    info[20] = 1; // time scale
    info[24..28].copy_from_slice(&8000u32.to_le_bytes());
    info[32] = 4; // four sample frames
    info[44] = 2;
    let mut stream = b"strl".to_vec();
    stream.extend(chunk(b"strh", &info));
    stream.extend(chunk(b"strf", &w[30..46]));
    let mut header = b"hdrl".to_vec();
    header.extend(chunk(b"avih", &main));
    header.extend(chunk(b"LIST", &stream));
    let mut data = b"movi".to_vec();
    data.extend(chunk(b"00wb", &w[54..]));
    let mut body = b"AVI ".to_vec();
    body.extend(chunk(b"LIST", &header));
    body.extend(chunk(b"LIST", &data));
    chunk(b"RIFF", &body)
}

#[test]
fn avi_class_uses_physical_pcm_chunk_offsets_and_rejects_truncated_riff() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let avi = &crate::misc::mfsrcsnk::CLSID_AVIByteStreamPlugin;
        let mut file = avi_pcm();
        read_first(resolve(avi, &file).unwrap(), &wave()[54..], 5_000);
        file.pop();
        assert_eq!(resolve(avi, &file).err(), Some(MF_E_INVALID_FILE_FORMAT));
        assert_eq!(
            resolve(avi, &wave()).err(),
            Some(MF_E_UNSUPPORTED_BYTESTREAM_TYPE)
        );
    }
}
