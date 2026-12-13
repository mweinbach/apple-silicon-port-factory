//! IMFTranscodeProfile (mfidl.h) and audio output type discovery.
//! Enumeration adapted from Wine 12.0-rc2 dlls/mf/main.c,
//! Copyright 2015 Austin English, LGPL-2.1-or-later.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable_once, write_null_out,
    ComObj, ComPtr, Guid,
};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_AUDIO;
use crate::misc::mfplat::mft_enum::MftRegisterTypeInfo;
use crate::misc::mfplat::{MFCreateCollection, MFTEnumEx, E_UNEXPECTED, MF_E_NO_MORE_TYPES};
use crate::misc::ole32::CoTaskMemFree;
use crate::types::{E_POINTER, HRESULT, S_FALSE, S_OK};

use super::{check_hr, receive_com, source_reader::IID_IMFTransform, MFShutdownObject};

pub(super) const IID_PROFILE: Guid = guid("4adfdba3-7ab0-4953-a62b-461e7ff3da1e");
pub(super) const CATEGORY_AUDIO_ENCODER: Guid = guid("91c64bd0-f91e-4d8c-9276-db248279d975");
const IID_CODEC_API: Guid = guid("901db4c7-31ce-41a2-85dc-8fa0bf41b8da");
const MF_E_TRANSCODE_NO_MATCHING_ENCODER: HRESULT = 0xc00d_a412u32 as HRESULT;

type Attributes = Mutex<[Option<Arc<ComPtr>>; 3]>;
type Profile = ComObj<Attributes>;

unsafe extern "win64" fn query(
    this: *mut Profile,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_PROFILE])
}

unsafe extern "win64" fn set<const N: usize>(this: *mut Profile, attrs: *mut c_void) -> HRESULT {
    let next = ComPtr::retain(attrs).map(Arc::new);
    let old = {
        let mut values = Profile::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut values[N], next)
    };
    // A guest's final Release can re-enter the profile.
    drop(old);
    S_OK
}

unsafe extern "win64" fn get<const N: usize>(this: *mut Profile, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let value = Profile::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner())[N]
        .clone();
    out.write_unaligned(value.map_or(null_mut(), |v| v.as_ref().clone().into_raw()));
    S_OK
}

pub(super) unsafe fn create_profile(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Attributes> as *const () as usize,
            com_release::<Attributes> as *const () as usize,
            set::<0> as *const () as usize,
            get::<0> as *const () as usize,
            set::<1> as *const () as usize,
            get::<1> as *const () as usize,
            set::<2> as *const () as usize,
            get::<2> as *const () as usize,
        ]
    });
    out.write_unaligned(Profile::new(vtable, Attributes::default()).cast());
    S_OK
}

unsafe fn first_encoder(subtype: Guid, flags: u32) -> Result<ComPtr, HRESULT> {
    let filter = MftRegisterTypeInfo {
        guid_major_type: MF_MEDIA_TYPE_AUDIO,
        guid_subtype: subtype,
    };
    let mut array = null_mut();
    let mut count = 0;
    check_hr(MFTEnumEx(
        &CATEGORY_AUDIO_ENCODER,
        flags,
        null(),
        &filter,
        &mut array,
        &mut count,
    ))?;
    if count == 0 {
        CoTaskMemFree(array.cast());
        return Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER);
    }
    if array.is_null() {
        return Err(E_UNEXPECTED);
    }
    let first = ComPtr::from_raw(array.read_unaligned());
    for index in 1..count as usize {
        drop(ComPtr::from_raw(array.add(index).read_unaligned()));
    }
    CoTaskMemFree(array.cast());
    first.ok_or(E_UNEXPECTED)
}

/// Apply the encoder properties supplied to IMFSinkWriter::SetInputMediaType.
/// IMFAttributes returns PROPVARIANTs, while ICodecAPI::SetValue expects
/// VARIANTs, so translate each value and free both owned representations.
unsafe fn configure_writer(transform: &ComPtr, attributes: *mut c_void) -> Result<(), HRESULT> {
    if attributes.is_null() {
        return Ok(());
    }
    let mut count = 0u32;
    check_hr(com_call_slot(
        attributes,
        30,
        &mut count as *mut u32 as u64,
        0,
        0,
    ))?;
    if count == 0 {
        return Ok(());
    }
    let codec = transform.query_interface(&IID_CODEC_API)?;
    for index in 0..count {
        let mut key = Guid::ZERO;
        let mut item = [0u64; 3];
        let mut value = [0u64; 3];
        check_hr(com_call_slot(
            attributes,
            31,
            u64::from(index),
            &mut key as *mut Guid as u64,
            item.as_mut_ptr() as u64,
        ))?;
        let hr = crate::misc::propsys::PropVariantToVariant(
            item.as_ptr().cast(),
            value.as_mut_ptr().cast(),
        );
        crate::misc::ole32::PropVariantClear(item.as_mut_ptr().cast());
        check_hr(hr)?;
        let hr = com_call_slot(
            codec.as_ptr(),
            9,
            &key as *const Guid as u64,
            value.as_mut_ptr() as u64,
            0,
        );
        crate::misc::oleaut32::VariantClear(value.as_mut_ptr().cast());
        if hr == S_FALSE {
            // ICodecAPI signals a read-only setting with S_FALSE.
            return Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER);
        }
        check_hr(hr)?;
    }
    Ok(())
}

/// Share registration, stream-ID checks, activation and rejected-candidate
/// cleanup with the topology builder. A writer already has a fixed upstream
/// and downstream type, so the activated transform must accept both as-is.
pub(crate) unsafe fn writer_encoder(
    input: *mut c_void,
    output: &ComPtr,
    major: Guid,
    parameters: *mut c_void,
) -> Result<(ComPtr, Guid), HRESULT> {
    use super::source_reader::{MF_E_TOPO_CODEC_NOT_FOUND, MF_E_TRANSFORM_TYPE_NOT_SET};
    use super::transcode_topology::{
        check_encoder_streams, try_registered_encoder, CATEGORY_VIDEO_ENCODER,
    };
    use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO;
    use crate::misc::mfplat::mft_enum::MFT_ENUM_FLAG_SYNCMFT;
    let category = if major == MF_MEDIA_TYPE_AUDIO {
        CATEGORY_AUDIO_ENCODER
    } else if major == MF_MEDIA_TYPE_VIDEO {
        CATEGORY_VIDEO_ENCODER
    } else {
        return Err(MF_E_TOPO_CODEC_NOT_FOUND);
    };
    let selected = try_registered_encoder(output, MFT_ENUM_FLAG_SYNCMFT, |object| {
        check_encoder_streams(object)?;
        configure_writer(object, parameters)?;
        let raw = object.as_ptr();
        let set_output = || com_call_slot(raw, 16, 0, output.as_usize() as u64, 0);
        let set_input = || com_call_slot(raw, 15, 0, input as u64, 0);
        let hr = set_output();
        if hr == MF_E_TRANSFORM_TYPE_NOT_SET {
            check_hr(set_input())?;
            check_hr(set_output())
        } else {
            check_hr(hr)?;
            check_hr(set_input())
        }
    });
    match selected {
        Ok((object, _, ())) => Ok((object, category)),
        Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER) => Err(MF_E_TOPO_CODEC_NOT_FOUND),
        Err(hr) => Err(hr),
    }
}

unsafe fn collect_types(encoder: &ComPtr) -> Result<ComPtr, HRESULT> {
    let types = receive_com(|p| MFCreateCollection(p))?;
    let mut index = 0u32;
    loop {
        let mut ty: *mut c_void = null_mut();
        let hr = com_call_slot(
            encoder.as_ptr(),
            14,
            0,
            index as u64,
            &mut ty as *mut _ as u64,
        );
        if hr == MF_E_NO_MORE_TYPES || hr == S_FALSE {
            return Ok(types);
        }
        check_hr(hr)?;
        let ty = ComPtr::from_raw(ty).ok_or(E_UNEXPECTED)?;
        check_hr(com_call_slot(types.as_ptr(), 5, ty.as_ptr() as u64, 0, 0))?;
        index = index.checked_add(1).ok_or(E_UNEXPECTED)?;
    }
}

pub(super) unsafe fn audio_types(
    subtype: *const Guid,
    flags: u32,
    config: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if subtype.is_null() || out.is_null() {
        return E_POINTER;
    }
    let result = (|| {
        let activation = first_encoder(subtype.read_unaligned(), flags)?;
        if !config.is_null() {
            // IMFActivate inherits IMFAttributes. Set configuration before activation.
            check_hr(com_call_slot(config, 32, activation.as_ptr() as u64, 0, 0))?;
        }
        let encoder = receive_com(|p| {
            com_call_slot(
                activation.as_ptr(),
                33,
                &IID_IMFTransform as *const Guid as u64,
                p as u64,
                0,
            )
        })?;
        let types = collect_types(&encoder);
        MFShutdownObject(encoder.as_ptr());
        types
    })();
    match result {
        Ok(types) => {
            out.write_unaligned(types.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_parameters_set_codec_variants_and_reject_read_only_properties() {
        use crate::misc::mfplat::MFCreateAttributes;
        const QUALITY: Guid = guid("98332df8-03cd-476b-89fa-3f9e442dec9f");
        type Codec = ComObj<Mutex<Option<(Guid, u16, u32)>>>;

        unsafe extern "win64" fn query_codec(
            this: *mut Codec,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_CODEC_API])
        }
        unsafe extern "win64" fn set_value(
            this: *mut Codec,
            key: *const Guid,
            value: *const u8,
        ) -> HRESULT {
            let vt = value.cast::<u16>().read_unaligned();
            let x = value.add(8).cast::<u32>().read_unaligned();
            if x == 100 {
                return S_FALSE;
            }
            *Codec::inner(this).lock().unwrap() = Some((key.read_unaligned(), vt, x));
            S_OK
        }
        static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
        unsafe {
            let table = register_vtable_once(&TABLE, || {
                let mut slots = [0; 10];
                slots[0] = query_codec as *const () as usize;
                slots[1] = com_add_ref::<Mutex<Option<(Guid, u16, u32)>>> as *const () as usize;
                slots[2] = com_release::<Mutex<Option<(Guid, u16, u32)>>> as *const () as usize;
                slots[9] = set_value as *const () as usize;
                slots
            });
            let codec = Codec::new(table, Mutex::new(None));
            let object = ComPtr::from_raw(codec.cast()).unwrap();
            let attrs = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
            assert_eq!(configure_writer(&object, attrs.as_ptr()), Ok(()));
            for (quality, expected) in
                [(75, Ok(())), (100, Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER))]
            {
                assert_eq!(
                    com_call_slot(
                        attrs.as_ptr(),
                        21,
                        &QUALITY as *const Guid as u64,
                        quality,
                        0
                    ),
                    S_OK
                );
                assert_eq!(configure_writer(&object, attrs.as_ptr()), expected);
                assert_eq!(
                    *Codec::inner(codec).lock().unwrap(),
                    Some((QUALITY, 19, 75))
                );
            }
        }
    }
    use crate::misc::mf::{MFCreateTranscodeProfile, MFTranscodeGetAudioOutputAvailableTypes};
    use crate::misc::mfplat::MFCreateAttributes;

    #[test]
    fn profile_retains_and_clears_independent_nullable_stores() {
        unsafe {
            assert_eq!(
                crate::lookup("mf.dll", "MFCreateTranscodeProfile"),
                Some(MFCreateTranscodeProfile as *const ())
            );
            assert_eq!(MFCreateTranscodeProfile(null_mut()), E_POINTER);
            let profile = receive_com(|p| MFCreateTranscodeProfile(p)).unwrap();
            let raw = profile.as_ptr();
            assert_eq!(profile.query_interface(&IID_PROFILE).unwrap().as_ptr(), raw);
            let mut buffer = [0xffu8; 9];
            let out = buffer.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut expected = Vec::new();
            for slot in [3, 5, 7] {
                assert_eq!(com_call_slot(raw, slot + 1, 0, 0, 0), E_POINTER);
                assert_eq!(com_call_slot(raw, slot + 1, out as u64, 0, 0), S_OK);
                assert!(out.read_unaligned().is_null());
                let attrs = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
                expected.push(attrs.as_ptr());
                assert_eq!(com_call_slot(raw, slot, attrs.as_ptr() as u64, 0, 0), S_OK);
            }
            for (slot, value) in [3, 5, 7].into_iter().zip(expected) {
                assert_eq!(com_call_slot(raw, slot + 1, out as u64, 0, 0), S_OK);
                let got = ComPtr::from_raw(out.read_unaligned()).unwrap();
                assert_eq!(got.as_ptr(), value);
                assert_eq!(com_call_slot(raw, slot, 0, 0, 0), S_OK);
                assert_eq!(com_call_slot(raw, slot + 1, out as u64, 0, 0), S_OK);
                assert!(out.read_unaligned().is_null());
                assert_eq!(crate::com::com_call_release(got.into_raw()), 0);
            }
            assert_eq!(buffer[0], 0xff);
        }
    }

    #[test]
    fn missing_audio_encoder_returns_no_collection() {
        unsafe {
            assert_eq!(
                crate::lookup("mf.dll", "MFTranscodeGetAudioOutputAvailableTypes"),
                Some(MFTranscodeGetAudioOutputAvailableTypes as *const ())
            );
            let mut out = 1usize as *mut c_void;
            assert_eq!(
                MFTranscodeGetAudioOutputAvailableTypes(null(), 0, null_mut(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            let subtype = guid("d699f37d-bc39-42ae-aa84-2fd6b12a6c54");
            assert_eq!(
                MFTranscodeGetAudioOutputAvailableTypes(&subtype, 0, null_mut(), &mut out),
                MF_E_TRANSCODE_NO_MATCHING_ENCODER
            );
            assert!(out.is_null());
        }
    }
}
