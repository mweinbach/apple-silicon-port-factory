//! Partial Media Foundation transcode topologies (mfidl.h). Sink activation
//! stays deferred until the topology loader requests a stream sink.
//! https://learn.microsoft.com/windows/win32/api/mfidl/nf-mfidl-mfcreatetranscodetopology
//! https://learn.microsoft.com/windows/win32/medfound/fast-transcode-objects
//! https://learn.microsoft.com/windows/win32/api/mfidl/ne-mfidl-mf_transcode_adjust_profile_flags
//! https://learn.microsoft.com/windows/win32/medfound/mf-transcode-qualityvsspeed
//! https://learn.microsoft.com/windows/win32/medfound/mf-transcode-containertype
//! https://learn.microsoft.com/windows/win32/medfound/mf-transcode-encodingprofile
//! https://learn.microsoft.com/windows/win32/codecapi/avenccommonqualityvsspeed-property

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, write_null_out, ComPtr, Guid,
};
use crate::misc::mfasfsrcsnk::{validate_sink_profile, MFCreateASFContentInfo, MFCreateASFProfile};
use crate::misc::mferror::{
    MF_E_INVALIDTYPE, MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_TRANSFORM_TYPE_NOT_SET,
};
use crate::misc::mfplat::format_helpers::{
    MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO, MF_MT_AUDIO_CHANNEL_MASK, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_PIXEL_ASPECT_RATIO,
};
use crate::misc::mfplat::mft_enum::{
    MftRegisterTypeInfo, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_FLAG_TRANSCODE_ONLY, MFT_TRANSFORM_CLSID_ATTRIBUTE,
};
use crate::misc::mfplat::{
    MFCreateMediaType, MFTEnumEx, E_UNEXPECTED, MF_ATTRIBUTES_MATCH_INTERSECTION,
    MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDMEDIATYPE, MF_E_NOT_INITIALIZED, MF_E_NO_MORE_TYPES,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::ole32::{CoTaskMemFree, PropVariantClear};
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_FALSE, S_OK};

use super::topo_loader::{MF_CONNECT_DIRECT, MF_TOPONODE_CONNECT_METHOD};
use super::transcode::{CATEGORY_AUDIO_ENCODER, IID_PROFILE};
use super::transcode_sink::{
    container_type, copy_type, get_guid, profile_store, stream_ids, ASF, IID_PROVIDER,
    MF_E_TRANSCODE_INVALID_PROFILE, MF_E_TRANSCODE_NO_CONTAINERTYPE, MP3,
};
use super::{
    check_hr, receive_com, source_reader::IID_IMFTransform, IID_IMFMediaSource, MFCreateTopology,
    MFCreateTopologyNode, MFCreateTranscodeProfile, MFCreateTranscodeSinkActivate,
    MFShutdownObject, MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_SOURCESTREAM_NODE,
    MF_TOPOLOGY_TRANSFORM_NODE, MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE,
    MF_TOPONODE_STREAMID, MF_TOPONODE_STREAM_DESCRIPTOR,
};

const MF_E_TRANSCODE_PROFILE_NO_MATCHING_STREAMS: HRESULT = 0xc00d_a411u32 as HRESULT;
pub(super) const MF_E_TRANSCODE_NO_MATCHING_ENCODER: HRESULT = 0xc00d_a412u32 as HRESULT;
const DONOT_INSERT_ENCODER: Guid = guid("f45aa7ce-ab24-4012-a11b-dc8220201410");
const ENCODING_PROFILE: Guid = guid("6947787c-f508-4ea9-b1e9-a1fe3a49fbc9");
const QUALITY_VS_SPEED: Guid = guid("98332df8-03cd-476b-89fa-3f9e442dec9f");
const IID_CODEC_API: Guid = guid("901db4c7-31ce-41a2-85dc-8fa0bf41b8da");
const ADJUST_PROFILE: Guid = guid("9c37c21b-060f-487c-a690-80d7f50d1c72");
const TOPOLOGY_MODE: Guid = guid("3e3df610-394a-40b2-9dea-3bab650bebf2");
const HARDWARE_MODE: Guid = guid("d2d362fd-4e4f-4191-a579-c618b66706af");
const TRANSFORM_OBJECT_ID: Guid = guid("88dcc0c9-293e-4e8b-9aeb-0ad64cc016b0");
pub(super) const CATEGORY_VIDEO_ENCODER: Guid = guid("f79eac7d-e545-4387-bdee-d647d7bde42a");
const TRANSFORM_ASYNC: Guid = guid("f81a699a-649a-497d-8c73-29f8fed6ad7a");
const TRANSFORM_ASYNC_UNLOCK: Guid = guid("e5666d6b-3422-4eb6-a421-da7db1f8e207");

pub(super) unsafe fn get_attr(
    obj: &ComPtr,
    key: &Guid,
    wide: bool,
) -> Result<Option<u64>, HRESULT> {
    let mut value = 0u64;
    let hr = com_call_slot(
        obj.as_ptr(),
        if wide { 8 } else { 7 },
        (key as *const Guid) as u64,
        (&mut value as *mut u64) as u64,
        0,
    );
    if hr == MF_E_ATTRIBUTENOTFOUND {
        return Ok(None);
    }
    check_hr(hr)?;
    Ok(Some(value))
}

pub(super) unsafe fn set_attr(
    obj: &ComPtr,
    slot: usize,
    key: &Guid,
    value: u64,
) -> Result<(), HRESULT> {
    check_hr(com_call_slot(
        obj.as_ptr(),
        slot,
        (key as *const Guid) as u64,
        value,
        0,
    ))
}

unsafe fn flag(obj: &ComPtr, key: &Guid) -> Result<bool, HRESULT> {
    match get_attr(obj, key, false)? {
        None | Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(MF_E_TRANSCODE_INVALID_PROFILE),
    }
}

// IMFAttributes::CopyAllItems clears the destination. Overlay the profile
// item by item so the source can supply missing attributes without replacing
// an explicit application setting. Each PROPVARIANT may own memory or a COM
// reference and must be cleared even when SetItem fails.
unsafe fn overlay_profile(dst: &ComPtr, attrs: &ComPtr) -> Result<(), HRESULT> {
    let mut count = 0u32;
    check_hr(com_call_slot(
        attrs.as_ptr(),
        30,
        (&mut count as *mut u32) as u64,
        0,
        0,
    ))?;
    for index in 0..count {
        let mut key = Guid::ZERO;
        let mut value = [0u64; 3];
        check_hr(com_call_slot(
            attrs.as_ptr(),
            31,
            u64::from(index),
            (&mut key as *mut Guid) as u64,
            value.as_mut_ptr() as u64,
        ))?;
        // Encoder controls do not describe the media type. The device
        // conformance profile only applies to ASF files.
        let result = if matches!(
            key,
            DONOT_INSERT_ENCODER | ENCODING_PROFILE | QUALITY_VS_SPEED
        ) {
            Ok(())
        } else {
            set_attr(dst, 18, &key, value.as_ptr() as u64)
        };
        let cleared = PropVariantClear(value.as_mut_ptr().cast());
        result?;
        check_hr(cleared)?;
    }
    Ok(())
}

fn same_frame_rate(source: u64, target: u64) -> bool {
    // A difference strictly below 1/1000 fps uses the source ratio.
    // Compare the rational numbers exactly even at DWORD limits.
    let (a, b) = (u128::from(source >> 32), u128::from(source as u32));
    let (c, d) = (u128::from(target >> 32), u128::from(target as u32));
    b != 0 && d != 0 && (a * d).abs_diff(c * b) * 1000 < b * d
}

unsafe fn target_type(
    major: Guid,
    input: &ComPtr,
    attrs: Option<&ComPtr>,
    inherit: bool,
) -> Result<(ComPtr, bool), HRESULT> {
    let direct = match attrs {
        Some(attrs) => flag(attrs, &DONOT_INSERT_ENCODER)?,
        None => false,
    };
    let target = if inherit || direct {
        copy_type(input)?
    } else {
        receive_com(|out| MFCreateMediaType(out))?
    };
    if let Some(attrs) = attrs {
        overlay_profile(&target, attrs)?;
    }
    match get_guid(&target, &MF_MT_MAJOR_TYPE) {
        Ok(value) if value == major => {}
        Err(MF_E_ATTRIBUTENOTFOUND) => set_attr(
            &target,
            24,
            &MF_MT_MAJOR_TYPE,
            (&major as *const Guid) as u64,
        )?,
        _ => return Err(MF_E_INVALIDMEDIATYPE),
    }
    let subtype = get_guid(&target, &MF_MT_SUBTYPE).map_err(|_| MF_E_INVALIDMEDIATYPE)?;
    if subtype == Guid::ZERO || (direct && subtype != get_guid(input, &MF_MT_SUBTYPE)?) {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    if direct {
        // Remuxing cannot change the encoded stream. Allow the application
        // to supply missing metadata, but reject a conflicting frame size,
        // audio channel count or other existing media attribute.
        let mut compatible = FALSE;
        check_hr(com_call_slot(
            target.as_ptr(),
            6,
            input.as_usize() as u64,
            u64::from(MF_ATTRIBUTES_MATCH_INTERSECTION),
            (&mut compatible as *mut i32) as u64,
        ))?;
        if compatible == FALSE {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
    }
    if major == MF_MEDIA_TYPE_VIDEO && !inherit && !direct {
        if get_attr(&target, &MF_MT_INTERLACE_MODE, false)?.is_none() {
            set_attr(&target, 21, &MF_MT_INTERLACE_MODE, 2)?; // Progressive
        }
        if let (Some(source), Some(requested)) = (
            get_attr(input, &MF_MT_FRAME_RATE, true)?,
            get_attr(&target, &MF_MT_FRAME_RATE, true)?,
        ) {
            if same_frame_rate(source, requested) {
                set_attr(&target, 22, &MF_MT_FRAME_RATE, source)?;
            }
        }
    }
    Ok((target, direct))
}

struct Encoder {
    transform: ComPtr,
    input: ComPtr,
    output: ComPtr,
    clsid: Option<Guid>,
    committed: bool,
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // On success the topology owns the transform. Before that point
        // even a later stream's failure must tear down this encoder.
        if !self.committed {
            unsafe {
                MFShutdownObject(self.transform.as_ptr());
            }
        }
    }
}

unsafe fn set_quality(transform: &ComPtr, quality: u32) -> Result<(), HRESULT> {
    // The SDK defines MF_TRANSCODE_QUALITYVSSPEED and
    // CODECAPI_AVEncCommonQualityVsSpeed as the same property. Its Win64
    // VARIANT is VT_UI4, with the DWORD payload beginning at offset 8.
    let codec = transform.query_interface(&IID_CODEC_API)?;
    let mut value = [19u64, u64::from(quality), 0];
    let hr = com_call_slot(
        codec.as_ptr(),
        9,
        (&QUALITY_VS_SPEED as *const Guid) as u64,
        value.as_mut_ptr() as u64,
        0,
    );
    if hr == S_FALSE {
        // ICodecAPI::SetValue returns S_FALSE for a read-only property.
        return Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER);
    }
    check_hr(hr)
}

unsafe fn set_encoder_input(
    transform: &ComPtr,
    input: &ComPtr,
    target: &ComPtr,
) -> Result<(), HRESULT> {
    let hr = com_call_slot(transform.as_ptr(), 15, 0, input.as_usize() as u64, 0);
    if !matches!(hr, MF_E_INVALIDMEDIATYPE | MF_E_INVALIDTYPE) {
        return check_hr(hr);
    }
    // The topology loader can insert a decoder or converter on this edge.
    set_available_input(transform, target, Some(input))
}

// Encoders frequently advertise only the uncompressed subtype. Complete
// missing fields on a private copy in the MFT's preferred order, then let
// SetInputType make the decision. Never replace an offered channel layout,
// frame size or rate just because the output profile requested another.
pub(super) unsafe fn set_available_input(
    transform: &ComPtr,
    target: &ComPtr,
    source: Option<&ComPtr>,
) -> Result<(), HRESULT> {
    let major = get_guid(target, &MF_MT_MAJOR_TYPE)?;
    let keys: &[(Guid, bool)] = match major {
        MF_MEDIA_TYPE_VIDEO => &[
            (MF_MT_FRAME_SIZE, true),
            (MF_MT_FRAME_RATE, true),
            (MF_MT_PIXEL_ASPECT_RATIO, true),
            (MF_MT_INTERLACE_MODE, false),
        ],
        MF_MEDIA_TYPE_AUDIO => &[
            (MF_MT_AUDIO_NUM_CHANNELS, false),
            (MF_MT_AUDIO_SAMPLES_PER_SECOND, false),
            (MF_MT_AUDIO_CHANNEL_MASK, false),
        ],
        _ => return Err(MF_E_INVALIDMEDIATYPE),
    };
    let raw = transform.as_ptr();
    for index in 0..=u32::MAX {
        let mut ptr = null_mut::<c_void>();
        let hr = com_call_slot(
            raw,
            13,
            0,
            u64::from(index),
            (&mut ptr as *mut *mut c_void) as u64,
        );
        if hr == MF_E_NO_MORE_TYPES || hr == S_FALSE {
            break;
        }
        check_hr(hr)?;
        let offered = ComPtr::from_raw(ptr).ok_or(E_UNEXPECTED)?;
        if get_guid(&offered, &MF_MT_MAJOR_TYPE).ok() != Some(major) {
            continue;
        }
        let candidate = copy_type(&offered)?;
        for &(key, wide) in keys {
            if get_attr(&candidate, &key, wide)?.is_some() {
                continue;
            }
            for hints in [Some(target), source].into_iter().flatten() {
                // A source channel mask cannot describe a downmix.
                if key == MF_MT_AUDIO_CHANNEL_MASK
                    && get_attr(hints, &MF_MT_AUDIO_NUM_CHANNELS, false)?
                        != get_attr(&candidate, &MF_MT_AUDIO_NUM_CHANNELS, false)?
                {
                    continue;
                }
                if let Some(value) = get_attr(hints, &key, wide)? {
                    set_attr(&candidate, if wide { 22 } else { 21 }, &key, value)?;
                    break;
                }
            }
        }
        let hr = com_call_slot(raw, 15, 0, candidate.as_usize() as u64, 0);
        if !matches!(hr, MF_E_INVALIDMEDIATYPE | MF_E_INVALIDTYPE) {
            return check_hr(hr);
        }
    }
    Err(MF_E_INVALIDMEDIATYPE)
}

pub(super) unsafe fn check_encoder_streams(transform: &ComPtr) -> Result<(), HRESULT> {
    let raw = transform.as_ptr();
    // Topology connections here are single-input, single-output branches.
    let (mut inputs, mut outputs) = (0u32, 0u32);
    check_hr(com_call_slot(
        raw,
        4,
        (&mut inputs as *mut u32) as u64,
        (&mut outputs as *mut u32) as u64,
        0,
    ))?;
    if (inputs, outputs) != (1, 1) {
        log::warn!(target: "mf", "Transcode encoder requires one input and one output, got {inputs} and {outputs}");
        return Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER);
    }
    let (mut input_id, mut output_id) = (0u32, 0u32);
    let hr = com_call_slot_raw(
        raw,
        5,
        &[
            1,
            (&mut input_id as *mut u32) as u64,
            1,
            (&mut output_id as *mut u32) as u64,
        ],
    )
    .ok_or(E_NOTIMPL)? as HRESULT;
    if hr != E_NOTIMPL {
        check_hr(hr)?;
        if (input_id, output_id) != (0, 0) {
            log::warn!(target: "mf", "Transcode encoder uses unsupported stream IDs {input_id} and {output_id}");
            return Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER);
        }
    }

    Ok(())
}

unsafe fn configure_transform(
    transform: &ComPtr,
    input: &ComPtr,
    target: &ComPtr,
    quality: Option<u32>,
) -> Result<(ComPtr, ComPtr), HRESULT> {
    let raw = transform.as_ptr();
    if let Ok(attrs) = receive_com(|out| com_call_slot(raw, 8, out as u64, 0, 0)) {
        if flag(&attrs, &TRANSFORM_ASYNC)? {
            set_attr(&attrs, 21, &TRANSFORM_ASYNC_UNLOCK, 1)?;
        }
    }
    check_encoder_streams(transform)?;
    if let Some(quality) = quality {
        set_quality(transform, quality)?;
    }
    let set_output = || com_call_slot(raw, 16, 0, target.as_usize() as u64, 0);
    let output_hr = set_output();
    if output_hr == MF_E_TRANSFORM_TYPE_NOT_SET {
        // Some encoders require the input media type first.
        set_encoder_input(transform, input, target)?;
        check_hr(set_output())?;
    } else {
        check_hr(output_hr)?;
        set_encoder_input(transform, input, target)?;
    }
    let input = receive_com(|out| com_call_slot(raw, 17, 0, out as u64, 0))?;
    let output = receive_com(|out| com_call_slot(raw, 18, 0, out as u64, 0))?;
    if get_guid(&input, &MF_MT_MAJOR_TYPE)? != get_guid(target, &MF_MT_MAJOR_TYPE)?
        || get_guid(&input, &MF_MT_SUBTYPE)? == Guid::ZERO
    {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    for key in [&MF_MT_MAJOR_TYPE, &MF_MT_SUBTYPE] {
        if get_guid(&output, key)? != get_guid(target, key)? {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
    }
    Ok((input, output))
}

unsafe fn select_encoder(
    input: &ComPtr,
    target: &ComPtr,
    hardware: bool,
    quality: Option<u32>,
) -> Result<Encoder, HRESULT> {
    let models = MFT_ENUM_FLAG_SYNCMFT
        | MFT_ENUM_FLAG_ASYNCMFT
        | if hardware { MFT_ENUM_FLAG_HARDWARE } else { 0 };
    let (transform, clsid, (input, output)) =
        try_registered_encoder(target, models, |transform| {
            configure_transform(transform, input, target, quality)
        })?;
    Ok(Encoder {
        transform,
        input,
        output,
        clsid,
        committed: false,
    })
}

pub(super) unsafe fn try_registered_encoder<T>(
    target: &ComPtr,
    models: u32,
    configure: impl Fn(&ComPtr) -> Result<T, HRESULT>,
) -> Result<(ComPtr, Option<Guid>, T), HRESULT> {
    const SORT_AND_FILTER: u32 = 0x40;
    let filter = MftRegisterTypeInfo {
        guid_major_type: get_guid(target, &MF_MT_MAJOR_TYPE)?,
        guid_subtype: get_guid(target, &MF_MT_SUBTYPE)?,
    };
    let category = if filter.guid_major_type == MF_MEDIA_TYPE_AUDIO {
        CATEGORY_AUDIO_ENCODER
    } else {
        CATEGORY_VIDEO_ENCODER
    };
    let flags = models | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_TRANSCODE_ONLY | SORT_AND_FILTER;
    let mut array = null_mut();
    let mut count = 0;
    check_hr(MFTEnumEx(
        &category,
        flags,
        null(),
        &filter,
        &mut array,
        &mut count,
    ))?;
    if count != 0 && array.is_null() {
        return Err(E_UNEXPECTED);
    }
    // Always consume every returned activation, including candidates after
    // the first usable one. A registration alone does not prove suitability.
    let mut result = Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER);
    for index in 0..count as usize {
        let Some(activation) = ComPtr::from_raw(array.add(index).read_unaligned()) else {
            continue;
        };
        if result.is_ok() || matches!(result, Err(E_OUTOFMEMORY)) {
            continue;
        }
        let activated = receive_com(|out| {
            com_call_slot(
                activation.as_ptr(),
                33,
                (&IID_IMFTransform as *const Guid) as u64,
                out as u64,
                0,
            )
        });
        let transform = match activated {
            Ok(value) => value,
            Err(hr) => {
                if hr == E_OUTOFMEMORY {
                    result = Err(hr);
                }
                continue;
            }
        };
        match configure(&transform) {
            Ok(configured) => {
                let clsid = get_guid(&activation, &MFT_TRANSFORM_CLSID_ATTRIBUTE)
                    .ok()
                    .filter(|id| *id != Guid::ZERO);
                result = Ok((transform, clsid, configured));
            }
            Err(hr) => {
                MFShutdownObject(transform.as_ptr());
                if hr == E_OUTOFMEMORY {
                    result = Err(hr);
                }
            }
        }
    }
    CoTaskMemFree(array.cast());
    result
}

struct Stream {
    descriptor: ComPtr,
    input: ComPtr,
    target: ComPtr,
    encoder: Option<Encoder>,
}

impl Stream {
    unsafe fn configure(
        descriptor: ComPtr,
        handler: &ComPtr,
        major: Guid,
        attrs: Option<&ComPtr>,
        inherit: bool,
        hardware: bool,
    ) -> Result<Self, HRESULT> {
        let input = match receive_com(|out| com_call_slot(handler.as_ptr(), 7, out as u64, 0, 0)) {
            Err(MF_E_NOT_INITIALIZED) => {
                receive_com(|out| com_call_slot(handler.as_ptr(), 5, 0, out as u64, 0))?
            }
            result => result?,
        };
        let (target, direct) = target_type(major, &input, attrs, inherit)?;
        let encoder = if direct {
            None
        } else {
            let quality = match attrs {
                Some(attrs) => match get_attr(attrs, &QUALITY_VS_SPEED, false)? {
                    Some(value @ 0..=100) => Some(value as u32),
                    Some(_) => return Err(MF_E_TRANSCODE_INVALID_PROFILE),
                    None => None,
                },
                None => None,
            };
            Some(select_encoder(&input, &target, hardware, quality)?)
        };
        Ok(Self {
            descriptor,
            input,
            target,
            encoder,
        })
    }

    fn output(&self) -> &ComPtr {
        self.encoder.as_ref().map_or(&self.target, |e| &e.output)
    }

    unsafe fn add_nodes(
        &self,
        graph: &ComPtr,
        source: &ComPtr,
        presentation: &ComPtr,
        sink: &ComPtr,
        stream_id: u32,
    ) -> Result<(), HRESULT> {
        let node = |kind| {
            let value = receive_com(|out| MFCreateTopologyNode(kind, out))?;
            check_hr(com_call_slot(
                graph.as_ptr(),
                34,
                value.as_usize() as u64,
                0,
                0,
            ))?;
            Ok::<_, HRESULT>(value)
        };
        let object = |node: &ComPtr, object: &ComPtr| {
            check_hr(com_call_slot(
                node.as_ptr(),
                33,
                object.as_usize() as u64,
                0,
                0,
            ))
        };
        let connect = |from: &ComPtr, to: &ComPtr| {
            check_hr(com_call_slot(from.as_ptr(), 40, 0, to.as_usize() as u64, 0))
        };
        let prefer = |node: &ComPtr, slot, ty: &ComPtr| {
            check_hr(com_call_slot(
                node.as_ptr(),
                slot,
                0,
                ty.as_usize() as u64,
                0,
            ))
        };
        let mut upstream = node(MF_TOPOLOGY_SOURCESTREAM_NODE)?;
        for (key, obj) in [
            (MF_TOPONODE_SOURCE, source),
            (MF_TOPONODE_PRESENTATION_DESCRIPTOR, presentation),
            (MF_TOPONODE_STREAM_DESCRIPTOR, &self.descriptor),
        ] {
            set_attr(&upstream, 27, &key, obj.as_usize() as u64)?;
        }
        prefer(&upstream, 44, &self.input)?;
        if let Some(encoder) = &self.encoder {
            let transform = node(MF_TOPOLOGY_TRANSFORM_NODE)?;
            object(&transform, &encoder.transform)?;
            if let Some(clsid) = &encoder.clsid {
                set_attr(
                    &transform,
                    24,
                    &TRANSFORM_OBJECT_ID,
                    (clsid as *const Guid) as u64,
                )?;
            }
            prefer(&transform, 46, &encoder.input)?;
            prefer(&transform, 44, &encoder.output)?;
            connect(&upstream, &transform)?;
            upstream = transform;
        }
        // The last edge already carries the requested encoded format.
        // A remux branch in particular must not gain a decoder or converter
        // if the sink rejects the input during topology resolution.
        set_attr(
            &upstream,
            21,
            &MF_TOPONODE_CONNECT_METHOD,
            u64::from(MF_CONNECT_DIRECT),
        )?;
        let output = node(MF_TOPOLOGY_OUTPUT_NODE)?;
        object(&output, sink)?;
        set_attr(&output, 21, &MF_TOPONODE_STREAMID, u64::from(stream_id))?;
        prefer(&output, 46, self.output())?;
        connect(&upstream, &output)
    }
}

// IMFTranscodeSinkInfoProvider supports only MP3, MP4 and 3GP. For ASF,
// the activation owns an IMFASFContentInfo, with stream numbers matching
// the output node IDs. Neither variant opens the destination at build time.
enum SinkConfig {
    Transcode(ComPtr),
    Asf(ComPtr),
}

trait Destination {
    unsafe fn set_output(&self, provider: &ComPtr) -> HRESULT;
    unsafe fn asf_activation(&self, info: &ComPtr) -> Result<ComPtr, HRESULT>;
}

impl Destination for *const u16 {
    unsafe fn set_output(&self, provider: &ComPtr) -> HRESULT {
        com_call_slot(provider.as_ptr(), 3, *self as u64, 0, 0)
    }

    unsafe fn asf_activation(&self, info: &ComPtr) -> Result<ComPtr, HRESULT> {
        receive_com(|out| super::MFCreateASFMediaSinkActivate(*self, info.as_ptr(), out))
    }
}

unsafe fn configure_asf(
    info: &ComPtr,
    streams: &[Option<Stream>; 2],
    ids: [u32; 2],
) -> Result<(), HRESULT> {
    let profile = receive_com(|out| MFCreateASFProfile(out))?;
    for (stream, id) in streams.iter().zip(ids) {
        let Some(stream) = stream else { continue };
        let config = receive_com(|out| {
            com_call_slot(
                profile.as_ptr(),
                38,
                stream.output().as_usize() as u64,
                out as u64,
                0,
            )
        })?;
        check_hr(com_call_slot(config.as_ptr(), 35, u64::from(id), 0, 0))?;
        check_hr(com_call_slot(
            profile.as_ptr(),
            36,
            config.as_usize() as u64,
            0,
            0,
        ))?;
    }
    check_hr(com_call_slot(
        info.as_ptr(),
        7,
        profile.as_usize() as u64,
        0,
        0,
    ))?;
    check_hr(validate_sink_profile(info.as_ptr()))
}

unsafe fn configure_profile(
    provider: &ComPtr,
    streams: &[Option<Stream>; 2],
    container: &ComPtr,
) -> Result<(), HRESULT> {
    // Build an adjusted profile without changing the caller's stores.
    let adjusted = receive_com(|out| MFCreateTranscodeProfile(out))?;
    check_hr(com_call_slot(
        adjusted.as_ptr(),
        7,
        container.as_usize() as u64,
        0,
        0,
    ))?;
    for (stream, slot) in streams.iter().zip([5, 3]) {
        if let Some(stream) = stream {
            check_hr(com_call_slot(
                adjusted.as_ptr(),
                slot,
                stream.output().as_usize() as u64,
                0,
                0,
            ))?;
        }
    }
    check_hr(com_call_slot(
        provider.as_ptr(),
        5,
        adjusted.as_usize() as u64,
        0,
        0,
    ))
}

unsafe fn build(
    source: *mut c_void,
    profile: *mut c_void,
    destination: impl Destination,
) -> Result<ComPtr, HRESULT> {
    if source.is_null() || profile.is_null() {
        return Err(E_POINTER);
    }
    let source = receive_com(|out| com_call_qi(source, &IID_IMFMediaSource, out))?;
    let profile = receive_com(|out| com_call_qi(profile, &IID_PROFILE, out))?;
    let container = profile_store(&profile, 8)?.ok_or(MF_E_TRANSCODE_NO_CONTAINERTYPE)?;
    let kind = container_type(&container)?;
    let (activation, config) = if kind == ASF {
        let info = receive_com(|out| MFCreateASFContentInfo(out))?;
        (destination.asf_activation(&info)?, SinkConfig::Asf(info))
    } else {
        let activation = receive_com(|out| MFCreateTranscodeSinkActivate(out))?;
        let provider = activation.query_interface(&IID_PROVIDER)?;
        check_hr(destination.set_output(&provider))?;
        (activation, SinkConfig::Transcode(provider))
    };
    let inherit = flag(&container, &ADJUST_PROFILE)?;
    let hardware = flag(&container, &TOPOLOGY_MODE)?;
    let video = profile_store(&profile, 6)?;
    let audio = profile_store(&profile, 4)?;
    if kind == ASF {
        for attrs in [video.as_ref(), audio.as_ref()].into_iter().flatten() {
            let mut ty = 0u32;
            let hr = com_call_slot(
                attrs.as_ptr(),
                4,
                (&ENCODING_PROFILE as *const Guid) as u64,
                (&mut ty as *mut u32) as u64,
                0,
            );
            if hr != MF_E_ATTRIBUTENOTFOUND {
                check_hr(hr)?;
                // An explicit template must also be persisted in the ASF
                // DeviceConformanceTemplate metadata, even for remuxing.
                log::warn!(target: "mf", "MFCreateTranscodeTopology cannot write an ASF device conformance template");
                return Err(MF_E_TRANSCODE_INVALID_PROFILE);
            }
        }
    }
    let use_all = inherit && video.is_none() && audio.is_none();
    let presentation = receive_com(|out| com_call_slot(source.as_ptr(), 8, out as u64, 0, 0))?;
    let pd = presentation.as_ptr();
    let mut count = 0u32;
    check_hr(com_call_slot(pd, 33, (&mut count as *mut u32) as u64, 0, 0))?;
    let mut any_selected = false;
    let mut streams = [None, None];
    for i in 0..count {
        let mut selected = FALSE;
        let descriptor = receive_com(|out| {
            com_call_slot(
                pd,
                34,
                u64::from(i),
                (&mut selected as *mut i32) as u64,
                out as u64,
            )
        })?;
        if selected == FALSE {
            continue;
        }
        any_selected = true;
        let handler = receive_com(|out| com_call_slot(descriptor.as_ptr(), 34, out as u64, 0, 0))?;
        let mut major = Guid::ZERO;
        check_hr(com_call_slot(
            handler.as_ptr(),
            8,
            (&mut major as *mut Guid) as u64,
            0,
            0,
        ))?;
        // Each supported file sink has at most one stream of either kind.
        // Keep only the first selected matching stream in the presentation.
        let stream = match major {
            MF_MEDIA_TYPE_VIDEO if kind != MP3 => Some((0, video.as_ref())),
            MF_MEDIA_TYPE_AUDIO => Some((1, audio.as_ref())),
            _ => None,
        };
        if let Some((index, attrs)) =
            stream.filter(|(n, attrs)| streams[*n].is_none() && (use_all || attrs.is_some()))
        {
            streams[index] = Some(Stream::configure(
                descriptor, &handler, major, attrs, inherit, hardware,
            )?);
        } else {
            check_hr(com_call_slot(pd, 36, u64::from(i), 0, 0))?;
        }
    }
    if !any_selected {
        return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
    }
    if streams.iter().all(Option::is_none) {
        return Err(MF_E_TRANSCODE_PROFILE_NO_MATCHING_STREAMS);
    }

    // Both output nodes reference the same activation so the destination
    // is opened only once when the partial topology is resolved.
    let (video_id, audio_id) = stream_ids(streams[0].is_some(), streams[1].is_some());
    match config {
        SinkConfig::Asf(info) => configure_asf(&info, &streams, [video_id, audio_id])?,
        SinkConfig::Transcode(provider) => configure_profile(&provider, &streams, &container)?,
    }
    let graph = receive_com(|out| MFCreateTopology(out))?;
    set_attr(&graph, 21, &HARDWARE_MODE, u64::from(hardware))?;
    for (stream, id) in streams.iter().zip([video_id, audio_id]) {
        if let Some(stream) = stream {
            stream.add_nodes(&graph, &source, &presentation, &activation, id)?;
        }
    }
    for stream in streams.iter_mut().flatten() {
        if let Some(encoder) = &mut stream.encoder {
            encoder.committed = true;
        }
    }
    Ok(graph)
}

pub(super) unsafe fn create(
    source: *mut c_void,
    name: *const u16,
    profile: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if name.is_null() {
        return E_POINTER;
    }
    match build(source, profile, name) {
        Ok(topology) => {
            out.write_unaligned(topology.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_release, qi_helper, register_vtable_once, ComObj,
        IID_IClassFactory,
    };
    use crate::misc::mf::{tests::transcode_test_encoder, MFCreateTranscodeTopology};
    use crate::misc::mfplat::format_helpers::mediatype_guid;
    use crate::misc::mfplat::{
        MFCreateAttributes, MFCreatePresentationDescriptor, MFCreateStreamDescriptor,
        MFTRegisterLocal, MFTUnregisterLocal,
    };
    use crate::strings::to_wide_z;
    use crate::types::E_INVALIDARG;
    use std::sync::OnceLock;

    const CONTAINER_TYPE: Guid = guid("150ff23f-4abc-478b-ac4f-e1916fba1cca");
    const MPEG4: Guid = guid("dc6cd05d-b9d0-40ef-bd35-fa622c1ab28a");
    const PCM: Guid = mediatype_guid(1);
    const MP3_AUDIO: Guid = mediatype_guid(0x55);
    const AAC_AUDIO: Guid = mediatype_guid(0x1610);
    const H264: Guid = mediatype_guid(u32::from_le_bytes(*b"H264"));

    impl Destination for &ComPtr {
        unsafe fn set_output(&self, provider: &ComPtr) -> HRESULT {
            com_call_slot(provider.as_ptr(), 4, self.as_usize() as u64, 0, 0)
        }

        unsafe fn asf_activation(&self, info: &ComPtr) -> Result<ComPtr, HRESULT> {
            receive_com(|out| {
                crate::misc::mf::MFCreateASFStreamingMediaSinkActivate(
                    self.as_ptr(),
                    info.as_ptr(),
                    out,
                )
            })
        }
    }

    unsafe fn media(major: Guid, subtype: Guid) -> ComPtr {
        let ty = receive_com(|out| MFCreateMediaType(out)).unwrap();
        for (key, value) in [(MF_MT_MAJOR_TYPE, major), (MF_MT_SUBTYPE, subtype)] {
            set_attr(&ty, 24, &key, (&value as *const Guid) as u64).unwrap();
        }
        ty
    }

    unsafe fn profile(video: Option<&ComPtr>, audio: Option<&ComPtr>, inherit: bool) -> ComPtr {
        let p = receive_com(|out| MFCreateTranscodeProfile(out)).unwrap();
        let attrs = receive_com(|out| MFCreateAttributes(out, 2)).unwrap();
        set_attr(&attrs, 24, &CONTAINER_TYPE, (&MPEG4 as *const Guid) as u64).unwrap();
        set_attr(&attrs, 21, &ADJUST_PROFILE, u64::from(inherit)).unwrap();
        for (slot, store) in [(3, audio), (5, video), (7, Some(&attrs))] {
            if let Some(store) = store {
                assert_eq!(
                    com_call_slot(p.as_ptr(), slot, store.as_usize() as u64, 0, 0),
                    S_OK
                );
            }
        }
        p
    }

    // The media source supplies a fresh presentation descriptor per call.
    // Stream descriptors, type handlers and presentation cloning use the
    // actual MFplat implementations.
    unsafe fn source(streams: &[(&ComPtr, bool)]) -> ComPtr {
        unsafe extern "win64" fn query(
            this: *mut ComObj<ComPtr>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IMFMediaSource])
        }
        unsafe extern "win64" fn get_presentation(
            this: *mut ComObj<ComPtr>,
            out: *mut *mut c_void,
        ) -> HRESULT {
            com_call_slot(ComObj::inner(this).as_ptr(), 37, out as u64, 0, 0)
        }
        static TABLE: OnceLock<[usize; 13]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut entries = [0; 13];
            entries[0] = query as *const () as usize;
            entries[1] = com_add_ref::<ComPtr> as *const () as usize;
            entries[2] = com_release::<ComPtr> as *const () as usize;
            entries[8] = get_presentation as *const () as usize;
            entries
        });
        let mut descriptors = Vec::new();
        for (index, &(ty, _)) in streams.iter().enumerate() {
            let descriptor = receive_com(|out| {
                MFCreateStreamDescriptor(10 + index as u32, 1, &ty.as_ptr(), out)
            })
            .unwrap();
            let handler =
                receive_com(|out| com_call_slot(descriptor.as_ptr(), 34, out as u64, 0, 0))
                    .unwrap();
            assert_eq!(
                com_call_slot(handler.as_ptr(), 6, ty.as_usize() as u64, 0, 0),
                S_OK
            );
            descriptors.push(descriptor);
        }
        let ptrs: Vec<_> = descriptors.iter().map(ComPtr::as_ptr).collect();
        let pd = receive_com(|out| {
            MFCreatePresentationDescriptor(ptrs.len() as u32, ptrs.as_ptr(), out)
        })
        .unwrap();
        for (index, &(_, selected)) in streams.iter().enumerate() {
            let slot = if selected { 35 } else { 36 };
            assert_eq!(com_call_slot(pd.as_ptr(), slot, index as u64, 0, 0), S_OK);
        }
        ComPtr::from_raw(ComObj::new(table, pd).cast()).unwrap()
    }

    unsafe fn topology(source: &ComPtr, profile: &ComPtr, name: &str) -> Result<ComPtr, HRESULT> {
        let name = to_wide_z(name);
        let mut storage = [0xaau8; 10];
        let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
        let hr = MFCreateTranscodeTopology(source.as_ptr(), name.as_ptr(), profile.as_ptr(), out);
        assert_eq!((storage[0], storage[9]), (0xaa, 0xaa));
        if hr < 0 {
            assert!(out.read_unaligned().is_null());
            Err(hr)
        } else {
            Ok(ComPtr::from_raw(out.read_unaligned()).unwrap())
        }
    }

    unsafe fn nodes(topology: &ComPtr) -> Vec<ComPtr> {
        let mut count = 0u16;
        assert_eq!(
            com_call_slot(topology.as_ptr(), 36, (&mut count as *mut u16) as u64, 0, 0),
            S_OK
        );
        (0..count)
            .map(|index| {
                receive_com(|out| {
                    com_call_slot(topology.as_ptr(), 37, u64::from(index), out as u64, 0)
                })
                .unwrap()
            })
            .collect()
    }

    unsafe fn node_kind(node: &ComPtr) -> u32 {
        let mut kind = u32::MAX;
        assert_eq!(
            com_call_slot(node.as_ptr(), 35, (&mut kind as *mut u32) as u64, 0, 0),
            S_OK
        );
        kind
    }

    unsafe fn downstream(node: &ComPtr) -> ComPtr {
        let mut index = u32::MAX;
        let next = receive_com(|out| {
            com_call_slot(
                node.as_ptr(),
                43,
                0,
                out as u64,
                (&mut index as *mut u32) as u64,
            )
        })
        .unwrap();
        assert_eq!(index, 0);
        next
    }

    #[test]
    fn topology_errors_distinguish_source_profile_encoder_and_file() {
        unsafe {
            let create: unsafe extern "win64" fn(
                *mut c_void,
                *const u16,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = MFCreateTranscodeTopology;
            assert_eq!(
                crate::lookup("mf.dll", "MFCreateTranscodeTopology"),
                Some(create as *const ())
            );
            assert_eq!(
                create(null_mut(), null(), null_mut(), null_mut()),
                E_POINTER
            );
            let pcm = media(MF_MEDIA_TYPE_AUDIO, PCM);
            let video = media(MF_MEDIA_TYPE_VIDEO, H264);
            let disabled = source(&[(&pcm, false)]);
            let selected = source(&[(&pcm, true)]);
            let missing = receive_com(|out| MFCreateTranscodeProfile(out)).unwrap();
            assert_eq!(
                topology(&selected, &missing, "out.mp4").unwrap_err(),
                MF_E_TRANSCODE_NO_CONTAINERTYPE
            );
            let only_video = profile(Some(&video), None, false);
            assert_eq!(
                topology(&disabled, &only_video, "out.mp4").unwrap_err(),
                MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED
            );
            assert_eq!(
                topology(&selected, &only_video, "out.mp4").unwrap_err(),
                MF_E_TRANSCODE_PROFILE_NO_MATCHING_STREAMS
            );
            for file in ["", "bad|name.mp4", "x?.mp4", "x*.mp4", "invalid:file.mp4"] {
                assert_eq!(
                    topology(&selected, &only_video, file).unwrap_err(),
                    E_INVALIDARG
                );
            }
            let custom = media(
                MF_MEDIA_TYPE_AUDIO,
                guid("9eeaa54c-4a1d-480c-90c8-5f18eaf31cdd"),
            );
            let no_codec = profile(None, Some(&custom), false);
            assert_eq!(
                topology(&selected, &no_codec, "out.mp4").unwrap_err(),
                MF_E_TRANSCODE_NO_MATCHING_ENCODER
            );
            set_attr(&custom, 21, &QUALITY_VS_SPEED, 101).unwrap();
            assert_eq!(
                topology(&selected, &no_codec, "out.mp4").unwrap_err(),
                MF_E_TRANSCODE_INVALID_PROFILE
            );
            set_attr(&custom, 21, &DONOT_INSERT_ENCODER, 1).unwrap();
            assert_eq!(
                topology(&selected, &no_codec, "out.mp4").unwrap_err(),
                MF_E_INVALIDMEDIATYPE
            );
            let remux = media(MF_MEDIA_TYPE_AUDIO, PCM);
            set_attr(&pcm, 21, &MF_MT_AUDIO_NUM_CHANNELS, 2).unwrap();
            set_attr(&remux, 21, &MF_MT_AUDIO_NUM_CHANNELS, 1).unwrap();
            set_attr(&remux, 21, &DONOT_INSERT_ENCODER, 1).unwrap();
            assert_eq!(
                target_type(MF_MEDIA_TYPE_AUDIO, &pcm, Some(&remux), false).unwrap_err(),
                MF_E_INVALIDMEDIATYPE
            );
        }
    }

    #[test]
    fn codec_quality_uses_ui4_and_rejects_read_only_settings() {
        use std::sync::atomic::{AtomicU32, Ordering};
        type Codec = ComObj<AtomicU32>;
        unsafe extern "win64" fn query(
            this: *mut Codec,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_CODEC_API])
        }
        unsafe extern "win64" fn set(
            this: *mut Codec,
            key: *const Guid,
            variant: *const [u64; 3],
        ) -> HRESULT {
            let [vt, value, pad] = variant.read_unaligned();
            if key.read_unaligned() != QUALITY_VS_SPEED || (vt, pad) != (19, 0) {
                return E_INVALIDARG;
            }
            match Codec::inner(this).compare_exchange(
                u32::MAX,
                value as u32,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => S_OK,
                Err(_) => S_FALSE,
            }
        }
        static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut entries = [0; 10];
            entries[0] = query as *const () as usize;
            entries[1] = com_add_ref::<AtomicU32> as *const () as usize;
            entries[2] = com_release::<AtomicU32> as *const () as usize;
            entries[9] = set as *const () as usize;
            entries
        });
        unsafe {
            let raw = Codec::new(table, AtomicU32::new(u32::MAX));
            let codec = ComPtr::from_raw(raw.cast()).unwrap();
            set_quality(&codec, 73).unwrap();
            assert_eq!(Codec::inner(raw).load(Ordering::Relaxed), 73);
            assert_eq!(
                set_quality(&codec, 80),
                Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER)
            );
            assert_eq!(Codec::inner(raw).load(Ordering::Relaxed), 73);
        }
    }

    #[test]
    fn unsupported_encoder_stream_layout_is_rejected_before_configuration() {
        type Layout = ComObj<[u32; 4]>;
        unsafe extern "win64" fn counts(
            this: *mut Layout,
            inputs: *mut u32,
            outputs: *mut u32,
        ) -> HRESULT {
            let layout = Layout::inner(this);
            inputs.write_unaligned(layout[0]);
            outputs.write_unaligned(layout[1]);
            S_OK
        }
        unsafe extern "win64" fn ids(
            this: *mut Layout,
            count_in: u32,
            input: *mut u32,
            count_out: u32,
            output: *mut u32,
        ) -> HRESULT {
            if count_in != 1 || count_out != 1 {
                return E_INVALIDARG;
            }
            let layout = Layout::inner(this);
            input.write_unaligned(layout[2]);
            output.write_unaligned(layout[3]);
            S_OK
        }
        static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                0,
                com_add_ref::<[u32; 4]> as *const () as usize,
                com_release::<[u32; 4]> as *const () as usize,
                0,
                counts as *const () as usize,
                ids as *const () as usize,
            ]
        });
        unsafe {
            for layout in [[2, 1, 0, 0], [1, 1, 7, 8]] {
                let transform = ComPtr::from_raw(Layout::new(table, layout).cast()).unwrap();
                assert_eq!(
                    check_encoder_streams(&transform),
                    Err(MF_E_TRANSCODE_NO_MATCHING_ENCODER)
                );
            }
        }
    }

    #[test]
    fn input_negotiation_continues_past_a_rejected_partial_type() {
        type Encoder = ComObj<[ComPtr; 2]>;
        unsafe extern "win64" fn available(
            this: *mut Encoder,
            id: u32,
            index: u32,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if id != 0 {
                return E_INVALIDARG;
            }
            let Some(ty) = Encoder::inner(this).get(index as usize) else {
                return MF_E_NO_MORE_TYPES;
            };
            out.write_unaligned(ty.clone().into_raw());
            S_OK
        }
        unsafe extern "win64" fn accept(
            this: *mut Encoder,
            id: u32,
            ty: *mut c_void,
            flags: u32,
        ) -> HRESULT {
            let Some(candidate) = ComPtr::retain(ty) else {
                return E_POINTER;
            };
            if (id, flags) == (0, 0)
                && Encoder::inner(this)
                    .iter()
                    .all(|offered| offered.as_ptr() != ty)
                && get_guid(&candidate, &MF_MT_SUBTYPE) == Ok(PCM)
                && get_attr(&candidate, &MF_MT_AUDIO_NUM_CHANNELS, false) == Ok(Some(2))
                && get_attr(&candidate, &MF_MT_AUDIO_SAMPLES_PER_SECOND, false) == Ok(Some(48000))
                && get_attr(&candidate, &MF_MT_AUDIO_CHANNEL_MASK, false) == Ok(None)
            {
                S_OK
            } else {
                MF_E_INVALIDMEDIATYPE
            }
        }
        static TABLE: OnceLock<[usize; 16]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut entries = [0; 16];
            entries[1] = com_add_ref::<[ComPtr; 2]> as *const () as usize;
            entries[2] = com_release::<[ComPtr; 2]> as *const () as usize;
            entries[13] = available as *const () as usize;
            entries[15] = accept as *const () as usize;
            entries
        });
        unsafe {
            let mono = media(MF_MEDIA_TYPE_AUDIO, PCM);
            let partial = media(MF_MEDIA_TYPE_AUDIO, PCM);
            set_attr(&mono, 21, &MF_MT_AUDIO_NUM_CHANNELS, 1).unwrap();
            let raw = Encoder::new(table, [mono.clone(), partial.clone()]);
            let transform = ComPtr::from_raw(raw.cast()).unwrap();
            let source = media(MF_MEDIA_TYPE_AUDIO, MP3_AUDIO);
            set_attr(&source, 21, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).unwrap();
            set_attr(&source, 21, &MF_MT_AUDIO_NUM_CHANNELS, 1).unwrap();
            set_attr(&source, 21, &MF_MT_AUDIO_CHANNEL_MASK, 4).unwrap();
            let target = media(MF_MEDIA_TYPE_AUDIO, AAC_AUDIO);
            set_attr(&target, 21, &MF_MT_AUDIO_NUM_CHANNELS, 2).unwrap();
            set_encoder_input(&transform, &source, &target).unwrap();
            assert_eq!(
                get_attr(&mono, &MF_MT_AUDIO_SAMPLES_PER_SECOND, false),
                Ok(None)
            );
            assert_eq!(
                get_attr(&partial, &MF_MT_AUDIO_NUM_CHANNELS, false),
                Ok(None)
            );
            assert_eq!(
                get_attr(&target, &MF_MT_AUDIO_SAMPLES_PER_SECOND, false),
                Ok(None)
            );
        }
    }

    #[test]
    fn video_profile_adjustment_preserves_overrides_and_exact_rate_boundary() {
        unsafe {
            let ratio = |a: u64, b: u64| (a << 32) | b;
            let input = media(MF_MEDIA_TYPE_VIDEO, H264);
            let requested = media(MF_MEDIA_TYPE_VIDEO, H264);
            set_attr(&input, 22, &MF_MT_FRAME_RATE, ratio(30000, 1001)).unwrap();
            set_attr(&input, 22, &MF_MT_FRAME_SIZE, ratio(1920, 1080)).unwrap();
            set_attr(&requested, 22, &MF_MT_FRAME_RATE, ratio(2997, 100)).unwrap();
            let adjust = |inherit| {
                target_type(MF_MEDIA_TYPE_VIDEO, &input, Some(&requested), inherit)
                    .unwrap()
                    .0
            };
            let adjusted = adjust(false);
            assert_eq!(
                get_attr(&adjusted, &MF_MT_FRAME_RATE, true).unwrap(),
                Some(ratio(30000, 1001))
            );
            assert_eq!(
                get_attr(&adjusted, &MF_MT_INTERLACE_MODE, false).unwrap(),
                Some(2)
            );
            assert_eq!(get_attr(&adjusted, &MF_MT_FRAME_SIZE, true).unwrap(), None);
            let inherited = adjust(true);
            assert_eq!(
                get_attr(&inherited, &MF_MT_FRAME_RATE, true).unwrap(),
                Some(ratio(2997, 100))
            );
            assert_eq!(
                get_attr(&inherited, &MF_MT_FRAME_SIZE, true).unwrap(),
                Some(ratio(1920, 1080))
            );
            assert_eq!(
                get_attr(&requested, &MF_MT_INTERLACE_MODE, false).unwrap(),
                None
            );
            assert!(!same_frame_rate(ratio(30, 1), ratio(30001, 1000)));
            assert!(!same_frame_rate(ratio(30, 0), ratio(30, 1)));
            assert!(same_frame_rate(u64::MAX, ratio(1, 1)));
        }
    }

    #[test]
    fn asf_topology_uses_its_own_activation_and_preserves_pcm_stream_type() {
        use crate::misc::mf::{
            transcode_sink::tests::stream_activation, IID_IMFStreamSink, MFCreateTopoLoader,
        };
        use crate::misc::mfplat::{
            IID_IMFActivate, MFInitMediaTypeFromWaveFormatEx, MFShutdown, MFStartup, MF_VERSION,
        };
        struct Platform;
        impl Drop for Platform {
            fn drop(&mut self) {
                unsafe {
                    MFShutdown();
                }
            }
        }
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, 0), S_OK);
            let _platform = Platform;
            let pcm = media(MF_MEDIA_TYPE_AUDIO, PCM);
            let wave = [
                1u8, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0, 0, 0,
            ];
            assert_eq!(
                MFInitMediaTypeFromWaveFormatEx(pcm.as_ptr(), wave.as_ptr(), 18),
                S_OK
            );
            let source = source(&[(&pcm, true)]);
            let direct = receive_com(|out| MFCreateAttributes(out, 1)).unwrap();
            set_attr(&direct, 21, &DONOT_INSERT_ENCODER, 1).unwrap();
            let profile = profile(None, Some(&direct), false);
            let container = profile_store(&profile, 8).unwrap().unwrap();
            set_attr(
                &container,
                24,
                &CONTAINER_TYPE,
                (&ASF as *const Guid) as u64,
            )
            .unwrap();

            // Exercise the public file path without activating or opening it.
            let file_graph = topology(&source, &profile, "deferred.asf").unwrap();
            let graph = nodes(&file_graph);
            assert_eq!(graph.len(), 2);
            let output = downstream(&graph[0]);
            assert_eq!(
                get_attr(&output, &MF_TOPONODE_STREAMID, false).unwrap(),
                Some(1)
            );
            let activation =
                receive_com(|out| com_call_slot(output.as_ptr(), 34, out as u64, 0, 0)).unwrap();
            assert!(activation.query_interface(&IID_IMFActivate).is_ok());
            assert!(activation.query_interface(&IID_PROVIDER).is_err());
            let preferred =
                receive_com(|out| com_call_slot(output.as_ptr(), 47, 0, out as u64, 0)).unwrap();
            assert_eq!(get_guid(&preferred, &MF_MT_SUBTYPE).unwrap(), PCM);

            // Resolve an equivalent graph against the actual in-memory ASF
            // streaming sink, then inspect its stream and negotiated type.
            let stream = stream_activation();
            let partial = build(source.as_ptr(), profile.as_ptr(), &stream).unwrap();
            let loader = receive_com(|out| MFCreateTopoLoader(out)).unwrap();
            let resolved = receive_com(|out| {
                com_call_slot(loader.as_ptr(), 3, partial.as_usize() as u64, out as u64, 0)
            })
            .unwrap();
            let output = downstream(&nodes(&resolved)[0]);
            let object =
                receive_com(|out| com_call_slot(output.as_ptr(), 34, out as u64, 0, 0)).unwrap();
            let sink_stream = object.query_interface(&IID_IMFStreamSink).unwrap();
            let mut number = 0u32;
            assert_eq!(
                com_call_slot(
                    sink_stream.as_ptr(),
                    8,
                    (&mut number as *mut u32) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(number, 1);
            let handler =
                receive_com(|out| com_call_slot(sink_stream.as_ptr(), 9, out as u64, 0, 0))
                    .unwrap();
            let current =
                receive_com(|out| com_call_slot(handler.as_ptr(), 7, out as u64, 0, 0)).unwrap();
            assert_eq!(get_guid(&current, &MF_MT_SUBTYPE).unwrap(), PCM);
            assert_eq!(
                get_attr(&current, &MF_MT_AUDIO_NUM_CHANNELS, false).unwrap(),
                Some(1)
            );
            assert_eq!(
                get_attr(&current, &MF_MT_AUDIO_SAMPLES_PER_SECOND, false).unwrap(),
                Some(8000)
            );
            let sink = receive_com(|out| com_call_slot(sink_stream.as_ptr(), 7, out as u64, 0, 0))
                .unwrap();
            assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);

            let template = to_wide_z("L1");
            set_attr(&direct, 25, &ENCODING_PROFILE, template.as_ptr() as u64).unwrap();
            assert_eq!(
                topology(&source, &profile, "template.asf").unwrap_err(),
                MF_E_TRANSCODE_INVALID_PROFILE
            );
        }
    }

    #[test]
    fn topology_loader_resolves_both_remux_branches_to_one_memory_sink() {
        use crate::misc::mf::{
            transcode_sink::tests::stream_activation, IID_IMFStreamSink, MFCreateTopoLoader,
        };
        use crate::misc::mfasfsrcsnk::IID_IMFFinalizableMediaSink;
        use crate::misc::mfplat::{MFCreateMemoryBuffer, MFCreateSample};
        use crate::misc::mfreadwrite::IID_IMFByteStream;
        unsafe {
            let audio = media(MF_MEDIA_TYPE_AUDIO, mediatype_guid(0x1610));
            let video = media(MF_MEDIA_TYPE_VIDEO, H264);
            set_attr(&audio, 21, &MF_MT_AUDIO_NUM_CHANNELS, 2).unwrap();
            set_attr(&audio, 21, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).unwrap();
            set_attr(&video, 22, &MF_MT_FRAME_SIZE, (32u64 << 32) | 16).unwrap();
            set_attr(&video, 22, &MF_MT_FRAME_RATE, (25u64 << 32) | 1).unwrap();
            let source = source(&[(&audio, true), (&video, true)]);
            let direct = receive_com(|out| MFCreateAttributes(out, 1)).unwrap();
            set_attr(&direct, 21, &DONOT_INSERT_ENCODER, 1).unwrap();
            let profile = profile(Some(&direct), Some(&direct), false);
            // Use the provider's byte stream destination instead of opening
            // an output file. Resolve and negotiate the actual partial graph.
            let stream = stream_activation();
            let partial = build(source.as_ptr(), profile.as_ptr(), &stream).unwrap();
            let loader = receive_com(|out| MFCreateTopoLoader(out)).unwrap();
            let resolved = receive_com(|out| {
                com_call_slot(loader.as_ptr(), 3, partial.as_usize() as u64, out as u64, 0)
            })
            .unwrap();
            let resolved_nodes = nodes(&resolved);
            assert_eq!(resolved_nodes.len(), 4);
            let mut shared_sink = None;
            let mut ids = Vec::new();
            // Synthetic black 32x16 H.264 Baseline frame and one silent
            // stereo AAC-LC frame, generated offline from color/anullsrc.
            let sps = [
                0x67, 0x42, 0xc0, 0x0a, 0xda, 0x2e, 0xc0, 0x44, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xc8,
                0x3c, 0x48, 0x9a, 0x80,
            ];
            let pps = [0x68, 0xce, 0x0f, 0xc8];
            let idr = [0x65, 0x88, 0x84, 0x3a, 0x26, 0x28, 0, 9, 2, 0xc9, 0xe0];
            let aac = [0x21, 0x10, 4, 0x60, 0x8c, 0x1c];
            let mut avc = Vec::new();
            for nal in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
                avc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                avc.extend_from_slice(nal);
            }
            let mut packets = Vec::new();
            for upstream in resolved_nodes
                .iter()
                .filter(|n| node_kind(n) == MF_TOPOLOGY_SOURCESTREAM_NODE)
            {
                assert_eq!(
                    get_attr(upstream, &MF_TOPONODE_CONNECT_METHOD, false).unwrap(),
                    Some(u64::from(MF_CONNECT_DIRECT))
                );
                let node = downstream(upstream);
                assert_eq!(node_kind(&node), MF_TOPOLOGY_OUTPUT_NODE);
                let object =
                    receive_com(|out| com_call_slot(node.as_ptr(), 34, out as u64, 0, 0)).unwrap();
                let stream = object.query_interface(&IID_IMFStreamSink).unwrap();
                let sink =
                    receive_com(|out| com_call_slot(stream.as_ptr(), 7, out as u64, 0, 0)).unwrap();
                let first = shared_sink.get_or_insert_with(|| sink.clone());
                assert_eq!(first.as_ptr(), sink.as_ptr());
                let mut id = 0u32;
                assert_eq!(
                    com_call_slot(stream.as_ptr(), 8, (&mut id as *mut u32) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(
                    get_attr(&node, &MF_TOPONODE_STREAMID, false).unwrap(),
                    Some(u64::from(id))
                );
                ids.push(id);
                let handler =
                    receive_com(|out| com_call_slot(stream.as_ptr(), 9, out as u64, 0, 0)).unwrap();
                let current =
                    receive_com(|out| com_call_slot(handler.as_ptr(), 7, out as u64, 0, 0))
                        .unwrap();
                assert_eq!(
                    get_guid(&current, &MF_MT_SUBTYPE).unwrap(),
                    if id == 1 {
                        H264
                    } else {
                        mediatype_guid(0x1610)
                    }
                );
                let sample = receive_com(|out| MFCreateSample(out)).unwrap();
                let (payload, duration) = if id == 1 {
                    (avc.as_slice(), 400_000)
                } else {
                    (aac.as_slice(), 213_333)
                };
                assert_eq!(com_call_slot(sample.as_ptr(), 36, 0, 0, 0), S_OK);
                assert_eq!(com_call_slot(sample.as_ptr(), 38, duration, 0, 0), S_OK);
                let buf =
                    receive_com(|out| MFCreateMemoryBuffer(payload.len() as u32, out)).unwrap();
                let mut data: *mut u8 = null_mut();
                assert_eq!(
                    com_call_slot(buf.as_ptr(), 3, (&mut data as *mut *mut u8) as u64, 0, 0),
                    S_OK
                );
                std::ptr::copy_nonoverlapping(payload.as_ptr(), data, payload.len());
                packets.extend_from_slice(payload);
                assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
                assert_eq!(
                    com_call_slot(buf.as_ptr(), 6, payload.len() as u64, 0, 0),
                    S_OK
                );
                assert_eq!(
                    com_call_slot(sample.as_ptr(), 42, buf.as_usize() as u64, 0, 0),
                    S_OK
                );
                assert_eq!(
                    com_call_slot(stream.as_ptr(), 10, sample.as_usize() as u64, 0, 0),
                    S_OK
                );
            }
            ids.sort();
            assert_eq!(ids, [1, 2]);
            let sink = shared_sink.unwrap();
            let finalize = sink.query_interface(&IID_IMFFinalizableMediaSink).unwrap();
            assert_eq!(com_call_slot(finalize.as_ptr(), 12, 0, 0, 0), S_OK);
            let bytes = receive_com(|out| {
                com_call_slot(
                    stream.as_ptr(),
                    33,
                    (&IID_IMFByteStream as *const Guid) as u64,
                    out as u64,
                    0,
                )
            })
            .unwrap();
            assert_eq!(com_call_slot(bytes.as_ptr(), 7, 0, 0, 0), S_OK);
            let mut length = 0u64;
            assert_eq!(
                com_call_slot(bytes.as_ptr(), 4, (&mut length as *mut u64) as u64, 0, 0),
                S_OK
            );
            assert!((128..65_536).contains(&length));
            let mut file = vec![0u8; length as usize];
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(
                    bytes.as_ptr(),
                    9,
                    file.as_mut_ptr() as u64,
                    length,
                    (&mut count as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(count as usize, file.len());
            assert_eq!(&file[4..12], b"ftypisom");
            let start = u32::from_be_bytes(file[..4].try_into().unwrap()) as usize;
            let end = start + 16 + packets.len();
            assert_eq!(&file[start..start + 8], b"\0\0\0\x01mdat");
            assert_eq!(
                &file[start + 8..start + 16],
                &((end - start) as u64).to_be_bytes()
            );
            assert_eq!(&file[start + 16..end], packets.as_slice());
            assert_eq!(&file[end + 4..end + 8], b"moov");
            let tracks = file[end..].windows(4).filter(|w| *w == b"trak").count();
            assert_eq!(tracks, 2);
            for kind in [b"avc1", b"avcC", b"mp4a", b"esds"] {
                assert!(file[end..].windows(4).any(|w| w == kind));
            }
            assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
        }
    }

    unsafe fn encoder_factory(ty: ComPtr) -> ComPtr {
        unsafe extern "win64" fn query(
            this: *mut ComObj<ComPtr>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IClassFactory])
        }
        unsafe extern "win64" fn make(
            this: *mut ComObj<ComPtr>,
            _outer: *mut c_void,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let encoder = transcode_test_encoder(ComObj::inner(this).as_ptr());
            let hr = com_call_qi(encoder, iid, out);
            com_call_release(encoder);
            hr
        }
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<ComPtr> as *const () as usize,
                com_release::<ComPtr> as *const () as usize,
                make as *const () as usize,
                0,
            ]
        });
        ComPtr::from_raw(ComObj::new(table, ty).cast()).unwrap()
    }

    #[test]
    fn transcode_topology_configures_a_registered_encoder_and_direct_branch() {
        unsafe {
            let pcm = media(MF_MEDIA_TYPE_AUDIO, PCM);
            set_attr(&pcm, 21, &MF_MT_AUDIO_NUM_CHANNELS, 2).unwrap();
            set_attr(&pcm, 21, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).unwrap();
            let aac = media(MF_MEDIA_TYPE_AUDIO, AAC_AUDIO);
            set_attr(&aac, 21, &MF_MT_AUDIO_NUM_CHANNELS, 1).unwrap();
            let video = media(MF_MEDIA_TYPE_VIDEO, H264);
            let direct = receive_com(|out| MFCreateAttributes(out, 1)).unwrap();
            set_attr(&direct, 21, &DONOT_INSERT_ENCODER, 1).unwrap();
            let profile = profile(Some(&direct), Some(&aac), true);
            let source = source(&[(&pcm, true), (&video, true), (&video, false)]);
            let factory = encoder_factory(aac.clone());
            let output = MftRegisterTypeInfo {
                guid_major_type: MF_MEDIA_TYPE_AUDIO,
                guid_subtype: AAC_AUDIO,
            };
            let name = to_wide_z("Topology negotiation test");
            assert_eq!(
                MFTRegisterLocal(
                    factory.as_ptr(),
                    &CATEGORY_AUDIO_ENCODER,
                    name.as_ptr(),
                    MFT_ENUM_FLAG_SYNCMFT,
                    0,
                    null(),
                    1,
                    &output,
                ),
                S_OK
            );
            // No sink activation, file, audio device or hardware is needed.
            let result = topology(&source, &profile, "out.mp4");
            let output_stream = super::super::transcode_sink::tests::stream_activation();
            let memory = build(source.as_ptr(), profile.as_ptr(), &output_stream);
            assert_eq!(MFTUnregisterLocal(factory.as_ptr()), S_OK);
            let graph = result.unwrap();
            drop((factory, source, profile));
            // Resolve the same profile against a memory sink. The loader
            // must negotiate the configured encoder's output after the
            // registration and all caller-owned source data are gone.
            let partial = memory.unwrap();
            let loader = receive_com(|out| crate::misc::mf::MFCreateTopoLoader(out)).unwrap();
            let resolved = receive_com(|out| {
                com_call_slot(loader.as_ptr(), 3, partial.as_usize() as u64, out as u64, 0)
            })
            .unwrap();
            let resolved_nodes = nodes(&resolved);
            assert_eq!(resolved_nodes.len(), 5);
            let audio_encoder = resolved_nodes
                .iter()
                .find(|node| node_kind(node) == MF_TOPOLOGY_TRANSFORM_NODE)
                .unwrap();
            let endpoint = downstream(audio_encoder);
            let audio_sink =
                receive_com(|out| com_call_slot(endpoint.as_ptr(), 34, out as u64, 0, 0))
                    .unwrap()
                    .query_interface(&crate::misc::mf::IID_IMFStreamSink)
                    .unwrap();
            let types =
                receive_com(|out| com_call_slot(audio_sink.as_ptr(), 9, out as u64, 0, 0)).unwrap();
            let negotiated =
                receive_com(|out| com_call_slot(types.as_ptr(), 7, out as u64, 0, 0)).unwrap();
            assert_eq!(get_guid(&negotiated, &MF_MT_SUBTYPE).unwrap(), AAC_AUDIO);
            assert_eq!(
                get_attr(&negotiated, &MF_MT_AUDIO_NUM_CHANNELS, false).unwrap(),
                Some(1)
            );
            assert_eq!(
                get_attr(&negotiated, &MF_MT_AUDIO_SAMPLES_PER_SECOND, false).unwrap(),
                Some(48000)
            );
            let sink =
                receive_com(|out| com_call_slot(audio_sink.as_ptr(), 7, out as u64, 0, 0)).unwrap();
            assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
            let nodes = nodes(&graph);
            assert_eq!(nodes.len(), 5);
            assert_eq!(get_attr(&graph, &HARDWARE_MODE, false).unwrap(), Some(0));
            let mut activation = None;
            let mut branch_ids = Vec::new();
            for source in nodes
                .iter()
                .filter(|n| node_kind(n) == MF_TOPOLOGY_SOURCESTREAM_NODE)
            {
                let input = receive_com(|out| com_call_slot(source.as_ptr(), 45, 0, out as u64, 0))
                    .unwrap();
                let mut next = downstream(source);
                let (id, subtype) = if get_guid(&input, &MF_MT_MAJOR_TYPE).unwrap()
                    == MF_MEDIA_TYPE_VIDEO
                {
                    assert_eq!(node_kind(&next), MF_TOPOLOGY_OUTPUT_NODE);
                    (1, H264)
                } else {
                    assert_eq!(node_kind(&next), MF_TOPOLOGY_TRANSFORM_NODE);
                    let encoder =
                        receive_com(|out| com_call_slot(next.as_ptr(), 34, out as u64, 0, 0))
                            .unwrap();
                    let source_type =
                        receive_com(|out| com_call_slot(encoder.as_ptr(), 17, 0, out as u64, 0))
                            .unwrap();
                    let encoded =
                        receive_com(|out| com_call_slot(encoder.as_ptr(), 18, 0, out as u64, 0))
                            .unwrap();
                    assert_eq!(get_guid(&source_type, &MF_MT_SUBTYPE).unwrap(), PCM);
                    assert_eq!(get_guid(&encoded, &MF_MT_SUBTYPE).unwrap(), AAC_AUDIO);
                    assert_eq!(
                        get_attr(&encoded, &MF_MT_AUDIO_NUM_CHANNELS, false).unwrap(),
                        Some(1)
                    );
                    assert_eq!(
                        get_attr(&encoded, &MF_MT_AUDIO_SAMPLES_PER_SECOND, false).unwrap(),
                        Some(48000)
                    );
                    next = downstream(&next);
                    (2, AAC_AUDIO)
                };
                assert_eq!(node_kind(&next), MF_TOPOLOGY_OUTPUT_NODE);
                assert_eq!(
                    get_attr(&next, &MF_TOPONODE_STREAMID, false).unwrap(),
                    Some(id)
                );
                branch_ids.push(id);
                let preferred =
                    receive_com(|out| com_call_slot(next.as_ptr(), 47, 0, out as u64, 0)).unwrap();
                assert_eq!(get_guid(&preferred, &MF_MT_SUBTYPE).unwrap(), subtype);
                let object =
                    receive_com(|out| com_call_slot(next.as_ptr(), 34, out as u64, 0, 0)).unwrap();
                let first = activation.get_or_insert_with(|| object.clone());
                assert_eq!(first.as_ptr(), object.as_ptr());
            }
            branch_ids.sort();
            assert_eq!(branch_ids, [1, 2]);
            let provider = activation.unwrap().query_interface(&IID_PROVIDER).unwrap();
            let mut info = [0u64; 4];
            assert_eq!(
                com_call_slot(provider.as_ptr(), 6, info.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!((info[0], info[2]), (1, 2));
            for (ptr, subtype) in [(info[1], H264), (info[3], AAC_AUDIO)] {
                let mt = ComPtr::from_raw(ptr as *mut c_void).unwrap();
                assert_eq!(get_guid(&mt, &MF_MT_SUBTYPE).unwrap(), subtype);
                assert_eq!(get_attr(&mt, &DONOT_INSERT_ENCODER, false).unwrap(), None);
            }
        }
    }
}
