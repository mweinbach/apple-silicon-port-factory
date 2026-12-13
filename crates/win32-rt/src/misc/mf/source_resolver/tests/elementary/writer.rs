//! Feed native MP3 reader output back into a fixed-stream writer. A separate
//! path uses a registered one-frame-delay test transform to exercise MFT
//! negotiation, stream changes, transform-provided samples, and drain.

use super::*;
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_release, qi_helper, register_vtable_once,
    ComObj, IID_IClassFactory,
};
use crate::misc::mf::tests::delayed_writer_test_encoder;
use crate::misc::mf::transcode::CATEGORY_AUDIO_ENCODER;
use crate::misc::mfplat::mft_enum::{MftRegisterTypeInfo, MFT_ENUM_FLAG_SYNCMFT};
use crate::misc::mfplat::{MFTRegisterLocal, MFTUnregisterLocal, MF_E_INVALIDINDEX};
use crate::misc::mfreadwrite::MFCreateSinkWriterFromMediaSink;
use std::sync::OnceLock;

type Factory = *mut ComObj<ComPtr>;

unsafe extern "win64" fn query(this: Factory, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IClassFactory])
}

unsafe extern "win64" fn create(
    this: Factory,
    _: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let object = delayed_writer_test_encoder(ComObj::inner(this).as_ptr());
    let status = com_call_qi(object, iid, out);
    com_call_release(object);
    status
}

unsafe extern "win64" fn lock(_: Factory, _: i32) -> HRESULT {
    S_OK
}

unsafe fn set_delayed_input(writer: &ComPtr, native: &ComPtr) {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    let table = register_vtable_once(&VT, || {
        [
            query as *const () as usize,
            com_add_ref::<ComPtr> as *const () as usize,
            com_release::<ComPtr> as *const () as usize,
            create as *const () as usize,
            lock as *const () as usize,
        ]
    });
    let factory = ComObj::new(table, native.clone());
    let input = MftRegisterTypeInfo {
        guid_major_type: MFMediaType_Audio,
        guid_subtype: guid("ad7705d1-7722-434e-be75-fd0584f77fd0"),
    };
    let output = MftRegisterTypeInfo {
        guid_major_type: MFMediaType_Audio,
        guid_subtype: MEDIASUBTYPE_MP3,
    };
    let mt = receive_com(|p| MFCreateMediaType(p)).unwrap();
    for (key, value) in [
        (MF_MT_MAJOR_TYPE, MFMediaType_Audio),
        (MF_MT_SUBTYPE, input.guid_subtype),
    ] {
        assert_eq!(
            com_call_slot(
                mt.as_ptr(),
                24,
                &key as *const _ as u64,
                &value as *const _ as u64,
                0
            ),
            S_OK
        );
    }
    let name = crate::strings::to_wide_z("Delayed writer registration");
    assert_eq!(
        MFTRegisterLocal(
            factory.cast(),
            &CATEGORY_AUDIO_ENCODER,
            name.as_ptr(),
            MFT_ENUM_FLAG_SYNCMFT,
            1,
            &input,
            1,
            &output
        ),
        S_OK
    );
    let status = com_call_slot(writer.as_ptr(), 4, 0, mt.as_usize() as u64, 0);
    let removed = MFTUnregisterLocal(factory.cast());
    ComObj::release(factory);
    assert_eq!((status, removed), (S_OK, S_OK));
}

unsafe fn len(stream: &ComPtr) -> u64 {
    let mut length = 0u64;
    assert_eq!(
        com_call_slot(stream.as_ptr(), 4, &mut length as *mut _ as u64, 0, 0),
        S_OK
    );
    length
}

#[test]
fn mp3_sample_delivery_uses_matching_native_metadata_and_drains_registered_encoders() {
    let _platform = crate::misc::mf::tests::TestPlatform::start();
    unsafe {
        let first = mp3_frame(9, false, 417);
        let second = mp3_frame(9, true, 418);
        let bytes = [first.clone(), second].concat();
        for (delayed, switch_to_native) in [(false, false), (true, false), (true, true)] {
            let reader = open(&bytes);
            let native =
                receive_com(|p| com_call_slot(reader.as_ptr(), 5, 0, 0, p as u64)).unwrap();
            let stream = byte_stream(&[]);
            let sink = receive_com(|p| mp4::MFCreateMP3MediaSink(stream.as_ptr(), p)).unwrap();
            let writer =
                receive_com(|p| MFCreateSinkWriterFromMediaSink(sink.as_ptr(), null_mut(), p))
                    .unwrap();
            if delayed {
                set_delayed_input(&writer, &native);
            } else {
                assert_eq!(
                    com_call_slot(writer.as_ptr(), 4, 0, native.as_usize() as u64, 0),
                    S_OK
                );
            }
            let mut category = Guid::ZERO;
            let transform = receive_com(|out| {
                com_call_slot_raw(
                    writer.as_ptr(),
                    14,
                    &[0, 0, &mut category as *mut Guid as u64, out as u64],
                )
                .unwrap() as HRESULT
            });
            if delayed {
                assert!(transform.is_ok());
                assert_eq!(category, CATEGORY_AUDIO_ENCODER);
            } else {
                assert_eq!(transform.err(), Some(MF_E_INVALIDINDEX));
            }
            assert_eq!(com_call_slot(writer.as_ptr(), 5, 0, 0, 0), S_OK);
            for _ in 0..2 {
                let sample = read(&reader).2.unwrap();
                assert_eq!(
                    com_call_slot(writer.as_ptr(), 6, 0, sample.as_usize() as u64, 0),
                    S_OK
                );
            }
            assert_eq!(
                len(&stream),
                if delayed { first.len() } else { bytes.len() } as u64
            );
            if switch_to_native {
                assert_eq!(
                    com_call_slot(writer.as_ptr(), 4, 0, native.as_usize() as u64, 0),
                    S_OK
                );
                // A format switch must drain the old encoder even when the
                // new format is accepted directly by the sink.
                assert_eq!(len(&stream), bytes.len() as u64);
            }
            assert_eq!(com_call_slot(writer.as_ptr(), 11, 0, 0, 0), S_OK);
            assert_eq!(len(&stream), bytes.len() as u64);
            assert_eq!(com_call_slot(stream.as_ptr(), 7, 0, 0, 0), S_OK);
            let mut copied = vec![0u8; bytes.len()];
            let mut actual = 0u32;
            assert_eq!(
                com_call_slot(
                    stream.as_ptr(),
                    9,
                    copied.as_mut_ptr() as u64,
                    copied.len() as u64,
                    &mut actual as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(actual as usize, bytes.len());
            assert_eq!(copied, bytes);
            drop(writer);
            assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
        }
    }
}
