//! AVI byte-stream handler. The avifil32 parser owns RIFF and index
//! validation. Keep only offsets and timestamps after opening the source.

use crate::com::{com_call_slot, ComPtr, Guid};
use crate::misc::avifil32::{inspect_avi, AviTrack};
use crate::misc::mf::{check_hr, open_indexed_stream, receive_com, IndexedSample, IndexedStream};
use crate::misc::mferror::{MF_E_INVALID_FILE_FORMAT, MF_E_UNSUPPORTED_BYTESTREAM_TYPE};
use crate::misc::mfplat::{
    byte_stream::Reader, format_helpers::MF_MT_FRAME_RATE, MFCreateMediaType,
    MFInitMediaTypeFromVideoInfoHeader, MFInitMediaTypeFromWaveFormatEx,
};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;

const TICKS: u128 = 10_000_000;
const AUDIO: u32 = u32::from_le_bytes(*b"auds");
const VIDEO: u32 = u32::from_le_bytes(*b"vids");
pub(super) const MAX_SCAN: u64 = 256 * 1024 * 1024;
const INVALID: HRESULT = MF_E_INVALID_FILE_FORMAT;

fn timestamp(track: &AviTrack, sample: u64) -> Result<i64, HRESULT> {
    let n = u128::from(sample) * u128::from(track.scale) * TICKS;
    i64::try_from(n / u128::from(track.rate)).map_err(|_| INVALID)
}

unsafe fn convert(id: u32, mut track: AviTrack) -> Result<IndexedStream, HRESULT> {
    let mt = receive_com(|out| MFCreateMediaType(out))?;
    let audio = match track.fcc_type {
        AUDIO if track.sample_size != 0 => {
            // Classic AVI strf can be PCMWAVEFORMAT (16 bytes). The MF
            // converter takes a full WAVEFORMATEX with the cbSize WORD.
            if track.format.len() == 16 {
                track.format.extend_from_slice(&0u16.to_le_bytes());
            }
            check_hr(MFInitMediaTypeFromWaveFormatEx(
                mt.as_ptr(),
                track.format.as_ptr(),
                track.format.len() as u32,
            ))?;
            true
        }
        VIDEO => {
            // Keep the BITMAPINFOHEADER including its codec-private data.
            // The exact fractional frame rate supersedes the rounded reference time.
            let mut vih = vec![0u8; 48];
            vih[40..48].copy_from_slice(&timestamp(&track, 1)?.to_le_bytes());
            vih.extend_from_slice(&track.format);
            let hr = MFInitMediaTypeFromVideoInfoHeader(
                mt.as_ptr(),
                vih.as_ptr(),
                vih.len() as u32,
                std::ptr::null(),
            );
            if hr < 0 {
                log::warn!(
                    "AVI source cannot describe video format for handler {:#x}",
                    track.fcc_handler
                );
                return Err(hr);
            }
            check_hr(com_call_slot(
                mt.as_ptr(),
                22,
                &MF_MT_FRAME_RATE as *const Guid as u64,
                u64::from(track.rate) << 32 | u64::from(track.scale),
                0,
            ))?;
            false
        }
        _ => return Err(INVALID),
    };
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(track.frames.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut position = u64::from(track.start);
    for frame in &track.frames {
        let start = timestamp(&track, position)?;
        let count = if audio {
            frame.length as u64 / u64::from(track.sample_size)
        } else {
            1
        };
        position = position.checked_add(count).ok_or(INVALID)?;
        // Zero-length dropped frames consume presentation time only.
        if frame.length == 0 {
            continue;
        }
        let end = timestamp(&track, position)?;
        samples.push(IndexedSample {
            offset: frame.offset as u64,
            size: frame.length as u32,
            pts: start,
            dts: start,
            duration: end - start,
            clean: audio || frame.key,
        });
    }
    if position != u64::from(track.start) + u64::from(track.length) {
        return Err(INVALID);
    }
    Ok(IndexedStream {
        id,
        media_type: mt,
        samples,
    })
}

pub(crate) unsafe fn open_avi_stream(stream: *mut c_void) -> Result<ComPtr, HRESULT> {
    let reader = Reader::open(stream)?;
    let mut prefix = [0u8; 12];
    if reader.length < 12 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    reader.read(0, &mut prefix)?;
    if &prefix[..4] != b"RIFF" || &prefix[8..] != b"AVI " {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    if reader.length > MAX_SCAN {
        log::warn!("AVI source exceeds the in-memory RIFF scan bound");
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(reader.length as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(reader.length as usize, 0u8);
    reader.read(0, &mut bytes)?;
    let tracks = inspect_avi(&bytes).map_err(|hr| match hr as u32 {
        0x8004_4067 => E_OUTOFMEMORY,                    // AVIERR_MEMORY
        0x8004_4065 => MF_E_UNSUPPORTED_BYTESTREAM_TYPE, // AVIERR_UNSUPPORTED
        _ => INVALID,
    })?;
    drop(bytes);
    if tracks.is_empty() {
        return Err(INVALID);
    }
    let inputs = tracks
        .into_iter()
        .enumerate()
        .map(|(i, track)| convert(i as u32 + 1, track))
        .collect::<Result<Vec<_>, _>>()?;
    open_indexed_stream(stream, "video/x-msvideo", reader.length, inputs)
}
