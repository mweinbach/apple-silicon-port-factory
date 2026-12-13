//! The WAVE archive sink writes complete PCM or IEEE float frames synchronously.
//! RIFF layout follows Wine 12.0-rc2 dlls/mfsrcsnk/wave.c
//! (Copyright 2022 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later).
//! Archive data is never changed while holding a mutex across a guest call.

use super::*;
use crate::misc::mf::check_hr;
use crate::misc::mferror::{
    MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST, MF_E_INVALID_STREAM_DATA,
    MF_E_NOTACCEPTING, MF_E_OUT_OF_RANGE,
};
use crate::misc::mfplat::format_helpers::{
    MF_AUDIO_FORMAT_FLOAT, MF_AUDIO_FORMAT_PCM, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_CHANNEL_MASK,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AUDIO_VALID_BITS_PER_SAMPLE,
    MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE,
};
use crate::misc::mfplat::sink_io::{bs_get_pos, bs_set_pos, bs_write_all, read_sample_bytes};
use crate::misc::mfplat::{MF_MT_SUBTYPE, MF_MT_USER_DATA};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

unsafe fn clone_type(mt: Object) -> Hr<Arc<OwnedCom>> {
    if mt.is_null() {
        return Err(E_POINTER);
    }
    let mut copy = std::ptr::null_mut();
    check_hr(MFCreateMediaType(&mut copy))?;
    let copy = OwnedCom::from_raw(copy).ok_or(E_OUTOFMEMORY)?;
    check_hr(com_call_slot(mt, 32, copy.as_ptr() as u64, 0, 0))?;
    Ok(copy)
}

// GetCurrentMediaType returns a copy, keeping guest attribute mutations out
// of both the negotiated type and the archive header prepared at creation.
pub(super) unsafe fn get_type(mt: &OwnedCom, out: *mut Object) -> HRESULT {
    match clone_type(mt.as_ptr()) {
        Ok(copy) => {
            out.write_unaligned(copy.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[derive(PartialEq)]
pub(super) struct Format {
    header: Vec<u8>,
    block: u16,
    fact: Option<usize>,
}

impl Format {
    pub(super) unsafe fn prepare(source: Object) -> Hr<(Arc<OwnedCom>, Arc<Self>)> {
        let media = clone_type(source)?;
        let mt = media.as_ptr();
        let read = |slot, key: &Guid| -> Hr<Option<u32>> {
            let mut out = 0u32;
            let hr = com_call_slot(
                mt,
                slot,
                key as *const Guid as u64,
                &mut out as *mut u32 as u64,
                0,
            );
            match hr {
                MF_E_ATTRIBUTENOTFOUND => Ok(None),
                S_OK => Ok(Some(out)),
                _ => Err(MF_E_INVALIDMEDIATYPE),
            }
        };
        let required = |key: &Guid| -> Hr<u32> {
            read(7, key)?
                .filter(|v| *v != 0)
                .ok_or(MF_E_INVALIDMEDIATYPE)
        };
        let mut subtype = Guid::ZERO;
        if com_call_slot(
            mt,
            10,
            &MF_MT_SUBTYPE as *const _ as u64,
            &mut subtype as *mut _ as u64,
            0,
        ) < 0
        {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let float = subtype == MF_AUDIO_FORMAT_FLOAT;
        if !float && subtype != MF_AUDIO_FORMAT_PCM {
            log::warn!("MFCreateWAVEMediaSink: compressed and non-PCM formats require codec-specific archive metadata");
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let channels = required(&MF_MT_AUDIO_NUM_CHANNELS)?;
        let rate = required(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
        let bits = required(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
        let valid = read(7, &MF_MT_AUDIO_VALID_BITS_PER_SAMPLE)?.unwrap_or(bits);
        let mask = read(7, &MF_MT_AUDIO_CHANNEL_MASK)?.unwrap_or(0);
        if !matches!(bits, 8 | 16 | 24 | 32 | 64)
            || (float && (!matches!(bits, 32 | 64) || valid != bits))
            || valid == 0
            || valid > bits
            || (mask != 0 && mask.count_ones() != channels)
        {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let block = channels
            .checked_mul(bits / 8)
            .and_then(|a| u16::try_from(a).ok())
            .ok_or(MF_E_INVALIDMEDIATYPE)?;
        let avg = rate
            .checked_mul(u32::from(block))
            .ok_or(MF_E_INVALIDMEDIATYPE)?;
        for (key, value) in [
            (&MF_MT_AUDIO_BLOCK_ALIGNMENT, block as u32),
            (&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg),
        ] {
            if read(7, key)?.is_some_and(|v| v != value && v != 0) {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            check_hr(com_call_slot(
                mt,
                21,
                key as *const _ as u64,
                value as u64,
                0,
            ))?;
        }
        let extended = channels > 2 || mask != 0 || valid != bits;
        let flags = if extended {
            MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE
        } else {
            0
        };
        let extra = read(14, &MF_MT_USER_DATA)?.unwrap_or(0);
        if extra > u16::MAX as u32 - if extended { 22 } else { 0 } {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let mut raw = std::ptr::null_mut();
        let mut size = 0u32;
        check_hr(MFCreateWaveFormatExFromMFMediaType(
            mt, &mut raw, &mut size, flags,
        ))?;
        if raw.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let mut format = std::slice::from_raw_parts(raw, size as usize).to_vec();
        CoTaskMemFree(raw.cast());
        if format.len() != (if extended { 40 } else { 18 }) + extra as usize {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        if extended {
            format[18..20].copy_from_slice(&(valid as u16).to_le_bytes());
        }
        let mut header = b"RIFF\0\0\0\0WAVEJUNK".to_vec();
        header.extend_from_slice(&28u32.to_le_bytes());
        header.extend_from_slice(&[0; 28]);
        header.extend_from_slice(b"fmt ");
        header.extend_from_slice(&size.to_le_bytes());
        header.extend_from_slice(&format);
        if header.len() & 1 != 0 {
            header.push(0);
        }
        let fact = if float {
            header.extend_from_slice(b"fact\x04\0\0\0");
            let offset = header.len();
            header.extend_from_slice(&[0; 4]);
            Some(offset)
        } else {
            None
        };
        header.extend_from_slice(b"data\0\0\0\0");
        Ok((
            media,
            Arc::new(Self {
                header,
                block,
                fact,
            }),
        ))
    }

    fn riff_size(&self, data: u32) -> Hr<u32> {
        data.checked_add(data & 1)
            .and_then(|n| n.checked_add(self.header.len() as u32 - 8))
            .ok_or(MF_E_OUT_OF_RANGE)
    }

    fn patch(&self, data: u32) -> Hr<Vec<u8>> {
        let mut header = self.header.clone();
        let data_size_at = header.len() - 4;
        header[4..8].copy_from_slice(&self.riff_size(data)?.to_le_bytes());
        header[data_size_at..].copy_from_slice(&data.to_le_bytes());
        if let Some(at) = self.fact {
            let samples = data / u32::from(self.block);
            header[at..at + 4].copy_from_slice(&samples.to_le_bytes());
        }
        Ok(header)
    }
}

pub(super) unsafe fn supports(obj: &WaveSinkObj, media: Object) -> Hr<()> {
    let expected = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.flags & SINK_SHUT_DOWN != 0 {
            return Err(MF_E_STREAMSINK_REMOVED);
        }
        st.format.clone()
    };
    let (_, candidate) = Format::prepare(media)?;
    if expected != candidate {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    Ok(())
}

// Taking the writer out of the state reserves the stream until all guest
// calls for one operation finish. Concurrent or recursive writes fail before
// they can interleave a second RIFF header or race a size backpatch.
#[derive(Default)]
pub(super) struct Writer {
    start: Option<u64>,
    data: u32,
    finalized: bool,
    poison: Option<HRESULT>,
}

pub(super) enum Operation {
    Sample(Object),
    Flush,
    Finalize,
}

impl Writer {
    fn check(&self) -> Hr<()> {
        if let Some(hr) = self.poison {
            return Err(hr);
        }
        if self.finalized {
            return Err(MF_E_INVALIDREQUEST);
        }
        Ok(())
    }

    unsafe fn output(&mut self, bs: Object, fmt: &Format, op: Operation) -> Hr<()> {
        self.check()?;
        let sample = match op {
            Operation::Sample(sample) => {
                let bytes = read_sample_bytes(sample)?;
                if bytes.len() % fmt.block as usize != 0 {
                    return Err(MF_E_INVALID_STREAM_DATA);
                }
                Some(bytes)
            }
            Operation::Flush => return check_hr(com_call_slot(bs, 16, 0, 0, 0)),
            Operation::Finalize => None,
        };
        let bytes = sample.as_ref().map_or(0, |b| b.len() as u32);
        let new_data = self.data.checked_add(bytes).ok_or(MF_E_OUT_OF_RANGE)?;
        let size = fmt.riff_size(new_data)?;
        let position = bs_get_pos(bs)?;
        let start = self.start.unwrap_or(position);
        let end = start
            .checked_add(u64::from(size) + 8)
            .ok_or(MF_E_OUT_OF_RANGE)?;
        if self.start.is_some()
            && position != start + fmt.header.len() as u64 + u64::from(self.data)
        {
            return Err(MF_E_INVALIDREQUEST);
        }
        // A partial stream write cannot be retried as a new sample. Preserve
        // the first failure rather than reporting a valid but truncated file.
        let result = (|| {
            if self.start.is_none() {
                check_hr(bs_write_all(bs, &fmt.header))?;
                self.start = Some(start);
            }
            if let Some(bytes) = sample {
                check_hr(bs_write_all(bs, &bytes))?;
                self.data = new_data;
            } else {
                if self.data & 1 != 0 {
                    check_hr(bs_write_all(bs, &[0]))?;
                }
                let patched = fmt.patch(self.data)?;
                check_hr(bs_set_pos(bs, start))?;
                let write = bs_write_all(bs, &patched);
                let restore = bs_set_pos(bs, end);
                check_hr(write)?;
                check_hr(restore)?;
                check_hr(com_call_slot(bs, 16, 0, 0, 0))?;
                self.finalized = true;
            }
            Ok(())
        })();
        if let Err(hr) = result {
            self.poison = Some(hr);
        }
        result
    }
}

pub(super) unsafe fn run(obj: &WaveSinkObj, op: Operation) -> Hr<()> {
    let (mut writer, bs, format) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.flags & SINK_SHUT_DOWN != 0 {
            return Err(match op {
                Operation::Sample(_) => MF_E_STREAMSINK_REMOVED,
                _ => MF_E_SHUTDOWN,
            });
        }
        (
            st.writer.take().ok_or(MF_E_NOTACCEPTING)?,
            st.bytestream.clone(),
            st.format.clone(),
        )
    };
    let result = writer.output(bs.as_ptr(), &format, op);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.writer = Some(writer);
    if st.flags & SINK_SHUT_DOWN != 0 {
        return Err(MF_E_SHUTDOWN);
    }
    result
}

pub(super) fn marker_ready(obj: &WaveSinkObj) -> Hr<()> {
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.flags & SINK_SHUT_DOWN != 0 {
        return Err(MF_E_SHUTDOWN);
    }
    st.writer.as_ref().ok_or(MF_E_NOTACCEPTING)?.check()
}
