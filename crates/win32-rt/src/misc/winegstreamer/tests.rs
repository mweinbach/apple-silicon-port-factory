use super::*;
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid, qi_helper,
    register_vtable_once, ComObj, ComPtr,
};
use crate::misc::colorcnv::{mf_attr_get_guid, mf_attr_get_u32, mf_attr_set_u64, IID_IMediaObject};
use crate::misc::mf::source_reader::{IID_IMFTransform, MF_E_TRANSFORM_TYPE_NOT_SET};
use crate::misc::mfplat::{
    format_helpers::{mediatype_guid, MF_MT_FRAME_SIZE, MF_MT_SAMPLE_SIZE, MF_VIDEO_FORMAT_YV12},
    MF_E_INVALIDSTREAMNUMBER, MF_E_NO_MORE_TYPES, MF_MT_SUBTYPE,
};
use crate::misc::wmvcore::{IID_IWMHeaderInfo3, IID_IWMSyncReader2};
use crate::types::{E_INVALIDARG, S_OK};
use std::{ptr::null_mut, sync::OnceLock};

unsafe extern "win64" fn outer_query(
    this: *mut ComObj<()>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[])
}

#[test]
fn reader_and_audio_delegation_preserve_controlling_identity() {
    unsafe {
        static OUTER: OnceLock<[usize; 3]> = OnceLock::new();
        let table = register_vtable_once(&OUTER, || {
            [
                outer_query as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
            ]
        });
        let owner = ComObj::new(table, ());
        let mut inner = owner.cast();
        assert_eq!(
            winegstreamer_create_wma_decoder(owner.cast(), &IID_IMFTransform, &mut inner),
            E_NOINTERFACE
        );
        assert_eq!(inner, owner.cast());
        for kind in [IID_IWMSyncReader2, IID_IMediaObject, IID_IMFTransform] {
            inner = null_mut();
            let hr = if kind == IID_IWMSyncReader2 {
                winegstreamer_create_wm_sync_reader(owner.cast(), &mut inner)
            } else {
                winegstreamer_create_wma_decoder(owner.cast(), &IID_IUnknown, &mut inner)
            };
            assert_eq!(hr, S_OK);
            assert!(!inner.is_null());
            assert_eq!(ComObj::ref_count(owner), 1);
            let mut view = null_mut();
            assert_eq!(com_call_qi(inner, &kind, &mut view), S_OK);
            assert_eq!(ComObj::ref_count(owner), 2);
            let mut result = null_mut();
            assert_eq!(com_call_qi(view, &IID_IUnknown, &mut result), S_OK);
            assert_eq!(result, owner.cast());
            assert_eq!(com_call_release(result), 2);
            assert_eq!(com_call_release(view), 1);
            assert_eq!(com_call_release(inner), 0);
        }
        assert_eq!(ComObj::release(owner), 0);
    }
}

#[test]
fn private_reader_and_wma_factories() {
    unsafe {
        assert_eq!(
            winegstreamer_create_wm_sync_reader(null_mut(), null_mut()),
            E_POINTER
        );
        let mut ptr = null_mut();
        assert_eq!(
            winegstreamer_create_wm_sync_reader(null_mut(), &mut ptr),
            S_OK
        );
        let reader = ComPtr::from_raw(ptr).unwrap();
        assert_eq!(
            reader
                .query_interface(&IID_IWMSyncReader2)
                .unwrap()
                .as_ptr(),
            ptr
        );
        let _header = reader.query_interface(&IID_IWMHeaderInfo3).unwrap();
        assert_eq!(com_call_slot(ptr, 3, 0, 0, 0), E_INVALIDARG);
        let mut count = u32::MAX;
        assert_eq!(
            com_call_slot(ptr, 14, &mut count as *mut _ as u64, 0, 0),
            S_OK
        );
        assert_eq!(count, 0);
        let unsupported = guid("aaaa1111-2222-3333-4444-005500550055");
        assert_eq!(
            winegstreamer_create_wma_decoder(null_mut(), &unsupported, &mut ptr),
            E_NOINTERFACE
        );
        assert!(ptr.is_null());
        assert_eq!(
            winegstreamer_create_wma_decoder(null_mut(), &IID_IMFTransform, &mut ptr),
            S_OK
        );
        let mft = ComPtr::from_raw(ptr).unwrap();
        let dmo = mft.query_interface(&IID_IMediaObject).unwrap();
        let mut inputs = 0u32;
        let mut outputs = 0u32;
        for (obj, slot) in [(mft.as_ptr(), 4), (dmo.as_ptr(), 3)] {
            assert_eq!(
                com_call_slot(
                    obj,
                    slot,
                    &mut inputs as *mut _ as u64,
                    &mut outputs as *mut _ as u64,
                    0
                ),
                S_OK
            );
            assert_eq!((inputs, outputs), (1, 1));
        }
        let mut status = 0x1234u32;
        assert_eq!(
            com_call_slot(ptr, 19, 0, &mut status as *mut _ as u64, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(status, 0x1234);
    }
}

#[test]
fn iv50_types_test_only_and_unaligned_status() {
    unsafe {
        assert_eq!(winegstreamer_create_video_decoder(null_mut()), E_POINTER);
        let mut t = null_mut();
        assert_eq!(winegstreamer_create_video_decoder(&mut t), S_OK);
        let decoder = ComPtr::from_raw(t).unwrap();
        assert_eq!(
            decoder.query_interface(&IID_IMFTransform).unwrap().as_ptr(),
            t
        );
        let mut mt = t;
        let types = &mut mt as *mut *mut c_void as u64;
        assert_eq!(
            com_call_slot(t, 14, 0, 0, types),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert!(mt.is_null());
        assert_eq!(com_call_slot(t, 13, 0, 1, types), MF_E_NO_MORE_TYPES);
        assert_eq!(com_call_slot(t, 13, 0, 0, types), S_OK);
        let input = ComPtr::from_raw(mt).unwrap();
        assert_eq!(
            mf_attr_get_guid(mt, &MF_MT_SUBTYPE),
            Some(mediatype_guid(u32::from_le_bytes(*b"IV50")))
        );
        assert_eq!(
            mf_attr_set_u64(mt, &MF_MT_FRAME_SIZE, (32u64 << 32) | 16),
            S_OK
        );
        assert_eq!(com_call_slot(t, 15, 0, mt as u64, 1), S_OK);
        assert_eq!(
            com_call_slot(t, 17, 0, types, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
        assert_eq!(com_call_slot(t, 15, 0, input.as_ptr() as u64, 0), S_OK);
        for i in 0..9 {
            assert_eq!(com_call_slot(t, 14, 0, i, types), S_OK);
            let media = ComPtr::from_raw(mt).unwrap();
            if i == 0 {
                assert_eq!(
                    mf_attr_get_guid(mt, &MF_MT_SUBTYPE),
                    Some(MF_VIDEO_FORMAT_YV12)
                );
                assert_eq!(mf_attr_get_u32(mt, &MF_MT_SAMPLE_SIZE), Some(768));
            }
            assert_eq!(com_call_slot(t, 16, 0, media.as_ptr() as u64, 1), S_OK);
            assert_eq!(
                com_call_slot(t, 18, 0, types, 0),
                MF_E_TRANSFORM_TYPE_NOT_SET
            );
            if i == 8 {
                assert_eq!(com_call_slot(t, 16, 0, media.as_ptr() as u64, 0), S_OK);
            }
        }
        assert_eq!(com_call_slot(t, 14, 0, 9, types), MF_E_NO_MORE_TYPES);
        let mut storage = [0x73u8; 6];
        let p = storage.as_mut_ptr().add(1) as u64;
        assert_eq!(com_call_slot(t, 19, 1, p, 0), MF_E_INVALIDSTREAMNUMBER);
        assert_eq!(storage, [0x73; 6]);
        assert_eq!(com_call_slot(t, 19, 0, p, 0), S_OK);
        assert_eq!(storage, [0x73, 1, 0, 0, 0, 0x73]);
        assert_eq!(com_call_slot(t, 15, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(t, 18, 0, types, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
    }
}

#[test]
fn wma_private_data_is_required_and_round_trips() {
    use crate::misc::mfplat::{MF_E_INVALIDMEDIATYPE, MF_MT_USER_DATA};
    use crate::misc::mp3dmod::{create_audio_mf_media_type, AudioStreamSpec};
    use crate::misc::wmadmod::{MEDIASUBTYPE_WMAUDIO2, WAVE_FORMAT_WMAUDIO2};
    unsafe {
        let mut t = null_mut();
        assert_eq!(
            winegstreamer_create_wma_decoder(null_mut(), &IID_IMFTransform, &mut t),
            S_OK
        );
        let _transform = ComPtr::from_raw(t).unwrap();
        let input = AudioStreamSpec {
            subtype: MEDIASUBTYPE_WMAUDIO2,
            format_tag: WAVE_FORMAT_WMAUDIO2,
            channels: 1,
            sample_rate: 44100,
            avg_bytes_per_sec: 16000,
            block_align: 743,
            bits_per_sample: 16,
            extra_data: Vec::new(),
        };
        let mt = create_audio_mf_media_type(&input).unwrap();
        let _owner = ComPtr::from_raw(mt).unwrap();
        assert_eq!(com_call_slot(t, 15, 0, mt as u64, 0), MF_E_INVALIDMEDIATYPE);
        let key = &MF_MT_USER_DATA as *const Guid as u64;
        let private = [0u8, 0, 0, 0, 1, 0, 0, 0, 0, 0];
        assert_eq!(
            com_call_slot(mt, 26, key, private.as_ptr() as u64, private.len() as u64),
            S_OK
        );
        assert_eq!(com_call_slot(t, 15, 0, mt as u64, 0), S_OK);
        let mut current = null_mut();
        assert_eq!(
            com_call_slot(t, 17, 0, &mut current as *mut _ as u64, 0),
            S_OK
        );
        let _current = ComPtr::from_raw(current).unwrap();
        let mut saved = [0xccu8; 10];
        let mut len = 0u32;
        let args = [
            key,
            saved.as_mut_ptr() as u64,
            saved.len() as u64,
            &mut len as *mut _ as u64,
        ];
        assert_eq!(
            crate::com::com_call_slot_raw(current, 15, &args).unwrap() as i32,
            S_OK
        );
        assert_eq!(len, 10);
        assert_eq!(saved, private);
        let out = create_audio_mf_media_type(&AudioStreamSpec::pcm(1, 44100, 16)).unwrap();
        let _out = ComPtr::from_raw(out).unwrap();
        assert_eq!(com_call_slot(t, 16, 0, out as u64, 0), S_OK);
        let mut status = 0u32;
        assert_eq!(
            com_call_slot(t, 19, 0, &mut status as *mut _ as u64, 0),
            S_OK
        );
        assert_eq!(status, 1);
        assert_eq!(com_call_slot(t, 16, 0, 0, 1), S_OK);
        assert_eq!(
            com_call_slot(t, 19, 0, &mut status as *mut _ as u64, 0),
            S_OK
        );
        assert_eq!(com_call_slot(t, 15, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(t, 19, 0, &mut status as *mut _ as u64, 0),
            MF_E_TRANSFORM_TYPE_NOT_SET
        );
    }
}
