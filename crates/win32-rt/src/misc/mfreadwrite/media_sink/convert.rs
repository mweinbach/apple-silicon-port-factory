//! Synchronous conversion for caller-supplied stream sinks.
//! Reuse the runtime's CResamplerMediaObject, including its channel matrix,
//! fractional phase, timestamps and native IMFTransform identity.

use super::*;
use crate::com::IID_IClassFactory;
use crate::misc::mf::source_reader::{
    allocate_stream_sample, IID_IMFTransform, MftOutputStreamInfo, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE,
};
use crate::misc::mfplat::{
    E_UNEXPECTED, MF_ATTRIBUTES_MATCH_OUR_ITEMS, MF_MEDIATYPE_EQUAL_MAJOR_TYPES, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE,
};
use crate::misc::resampledmo::{self, MftOutputDataBuffer};

pub(super) struct Converter {
    pub object: ComPtr,
    pub category: Guid,
    // An encoder can signal a stream change. The current sink type is
    // fixed, so only a renegotiation of this exact type is permitted.
    target: Option<ComPtr>,
}

impl Drop for Converter {
    fn drop(&mut self) {
        if self.target.is_some() {
            unsafe {
                crate::misc::mf::MFShutdownObject(self.object.as_ptr());
            }
        }
    }
}

unsafe fn guid_attr(mt: Object, key: &Guid) -> Hr<Guid> {
    let mut value = Guid::ZERO;
    check_hr(com_call_slot(
        mt,
        10,
        key as *const _ as u64,
        &mut value as *mut _ as u64,
        0,
    ))?;
    Ok(value)
}

unsafe fn uncompressed_audio(mt: Object) -> bool {
    if guid_attr(mt, &MF_MT_MAJOR_TYPE) != Ok(MFMediaType_Audio) {
        return false;
    }
    guid_attr(mt, &MF_MT_SUBTYPE)
        .is_ok_and(|subtype| subtype == MFAudioFormat_PCM || subtype == MFAudioFormat_Float)
}

// A WAVE sink fills in derived block alignment and byte rate on its private
// type. IsEqual compares every attribute, so it may reject the original
// caller type even though its interleaved frames are already identical.
// Require the same underlying format before asking the handler to validate
// the complete input, including explicit alignment, masks and valid bits.
unsafe fn accepts_native_audio(input: Object, output: Object, handler: Object) -> bool {
    if guid_attr(input, &MF_MT_SUBTYPE) != guid_attr(output, &MF_MT_SUBTYPE) {
        return false;
    }
    for key in [
        MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_SECOND,
        MF_MT_AUDIO_BITS_PER_SAMPLE,
    ] {
        let read = |mt: Object| {
            let mut value = 0u32;
            let hr = com_call_slot(
                mt,
                7,
                &key as *const Guid as u64,
                &mut value as *mut u32 as u64,
                0,
            );
            (hr == S_OK && value != 0).then_some(value)
        };
        let Some(value) = read(input) else {
            return false;
        };
        if read(output) != Some(value) {
            return false;
        }
    }
    com_call_slot(handler, 3, input as u64, 0, 0) == S_OK
}

impl Converter {
    pub(super) unsafe fn negotiate(
        input: Object,
        output: Object,
        handler: Object,
        disable_converters: bool,
        parameters: Object,
    ) -> Hr<Option<Arc<Self>>> {
        let mut flags = 0u32;
        let hr = com_call_slot(input, 35, output as u64, &mut flags as *mut _ as u64, 0);
        check_hr(hr)?;
        if hr == S_OK {
            return Ok(None);
        }
        if flags & MF_MEDIATYPE_EQUAL_MAJOR_TYPES == 0 {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        if !(uncompressed_audio(input) && uncompressed_audio(output)) {
            let from = guid_attr(input, &MF_MT_SUBTYPE)?;
            let to = guid_attr(output, &MF_MT_SUBTYPE)?;
            let major = guid_attr(output, &MF_MT_MAJOR_TYPE)?;
            if major == MFMediaType_Audio
                && from == to
                && to == crate::misc::mp3dmod::MEDIASUBTYPE_MP3
            {
                // MFCreateMP3MediaSink supplies only the major type and
                // subtype. Native MP3 inputs carry additional stream metadata.
                // Require every sink-side attribute to agree before bypassing.
                let mut compatible = 0i32;
                check_hr(com_call_slot(
                    output,
                    6,
                    input as u64,
                    MF_ATTRIBUTES_MATCH_OUR_ITEMS as u64,
                    &mut compatible as *mut i32 as u64,
                ))?;
                if compatible != 0 {
                    return Ok(None);
                }
            }
            let target = ComPtr::retain(output).ok_or(E_POINTER)?;
            let (object, category) = crate::misc::mf::writer_encoder(input, &target, major, parameters)
                .inspect_err(|hr| {
                    log::warn!(target: "mfreadwrite", "No suitable synchronous encoder for {:?} to {:?} ({hr:#x})", from, to);
                })?;
            return Ok(Some(Arc::new(Self {
                object,
                category,
                target: Some(target),
            })));
        }
        if accepts_native_audio(input, output, handler) {
            return Ok(None);
        }
        // MF_READWRITE_DISABLE_CONVERTERS suppresses uncompressed format
        // conversion while still allowing encoders and direct passthrough.
        if disable_converters {
            return Err(crate::misc::mf::source_reader::MF_E_TOPO_CODEC_NOT_FOUND);
        }
        let factory = receive_com(|p| {
            resampledmo::DllGetClassObject(
                &resampledmo::CLSID_CRESAMPLER_MEDIA_OBJECT,
                &IID_IClassFactory,
                p,
            )
        })?;
        let object = receive_com(|p| {
            com_call_slot(
                factory.as_ptr(),
                3,
                0,
                &IID_IMFTransform as *const Guid as u64,
                p as u64,
            )
        })?;
        check_hr(com_call_slot(object.as_ptr(), 15, 0, input as u64, 0))?;
        check_hr(com_call_slot(object.as_ptr(), 16, 0, output as u64, 0))?;
        Ok(Some(Arc::new(Self {
            object,
            category: MFT_CATEGORY_AUDIO_EFFECT,
            target: None,
        })))
    }

    unsafe fn message(&self, message: u32) -> Hr<()> {
        check_hr(com_call_slot(
            self.object.as_ptr(),
            23,
            message as u64,
            0,
            0,
        ))
    }

    pub(super) unsafe fn start(&self) -> Hr<()> {
        self.message(0x1000_0000)?; // MFT_MESSAGE_NOTIFY_BEGIN_STREAMING
        self.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM)
    }

    pub(super) unsafe fn flush(&self) -> Hr<()> {
        self.message(MFT_MESSAGE_COMMAND_FLUSH)
    }

    pub(super) unsafe fn submit(&self, sample: Object) -> Hr<Vec<Packet>> {
        let submit = || com_call_slot(self.object.as_ptr(), 24, 0, sample as u64, 0);
        let mut packets = Vec::new();
        let hr = submit();
        if hr == MF_E_NOTACCEPTING {
            packets = self.pull()?;
            check_hr(submit())?;
        } else {
            check_hr(hr)?;
        }
        packets.extend(self.pull()?);
        Ok(packets)
    }

    pub(super) unsafe fn drain(&self) -> Hr<Vec<Packet>> {
        self.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM)?;
        self.message(MFT_MESSAGE_COMMAND_DRAIN)?;
        let packets = self.pull()?;
        if self.target.is_some() {
            self.message(0x1000_0001)?; // MFT_MESSAGE_NOTIFY_END_STREAMING
        }
        Ok(packets)
    }

    unsafe fn output_info(&self) -> Hr<MftOutputStreamInfo> {
        let mut info = MftOutputStreamInfo::default();
        check_hr(com_call_slot(
            self.object.as_ptr(),
            7,
            0,
            &mut info as *mut MftOutputStreamInfo as u64,
            0,
        ))?;
        if self.target.is_none() {
            // The resampler advertises a minimum of one PCM frame. Provide
            // enough space to batch output while respecting its alignment.
            info.cb_size = info.cb_size.max(65536);
        }
        Ok(info)
    }

    unsafe fn pull(&self) -> Hr<Vec<Packet>> {
        let mut packets = Vec::new();
        let mut info = self.output_info()?;
        let mut changed = false;
        loop {
            let supplies = info.dw_flags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)
                != 0;
            let supplied = if supplies {
                None
            } else {
                Some(ComPtr::from_raw(allocate_stream_sample(&info)?).ok_or(E_UNEXPECTED)?)
            };
            let caller_sample = supplied.as_ref().map_or(null_mut(), ComPtr::as_ptr);
            let mut output = MftOutputDataBuffer {
                dw_stream_id: 0,
                p_sample: caller_sample,
                dw_status: 0,
                p_events: null_mut(),
            };
            let mut status = 0u32;
            let hr = com_call_slot_raw(
                self.object.as_ptr(),
                25,
                &[
                    0,
                    1,
                    &mut output as *mut _ as u64,
                    &mut status as *mut _ as u64,
                ],
            )
            .map_or(E_NOTIMPL, |v| v as HRESULT);
            drop(ComPtr::from_raw(output.p_events));
            let sample = if output.p_sample == caller_sample {
                supplied
            } else {
                ComPtr::from_raw(output.p_sample)
            };
            if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
                break;
            }
            if hr == MF_E_TRANSFORM_STREAM_CHANGE && !changed {
                let target = self.target.as_ref().ok_or(hr)?;
                check_hr(com_call_slot(
                    self.object.as_ptr(),
                    16,
                    0,
                    target.as_usize() as u64,
                    0,
                ))?;
                info = self.output_info()?;
                changed = true;
                continue;
            }
            check_hr(hr)?;
            if output.dw_status & 0x300 == 0x300 {
                // MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE
                break;
            }
            packets.push(Packet::new(sample.ok_or(E_UNEXPECTED)?)?);
            // Encoders may yield more than one output for a single input.
            // The resampler explicitly indicates incomplete output.
            if self.target.is_none() && output.dw_status & 0x0100_0000 == 0 {
                break;
            }
        }
        Ok(packets)
    }
}
