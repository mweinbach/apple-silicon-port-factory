//! Map ISO sample descriptions to Media Foundation media types.

use super::isobmff::{Codec, Movie, Track};
use super::{check_hr, create_source, receive_com, ComPtr, Guid, IndexedStream, Input, Transform};
use crate::com::com_call_slot;
use crate::misc::mferror::MF_E_INVALID_FILE_FORMAT;
use crate::misc::mfplat::format_helpers::{MF_MEDIA_TYPE_VIDEO, MF_MT_PIXEL_ASPECT_RATIO};
use crate::misc::mfplat::{
    MFCreateMediaType, MFInitMediaTypeFromWaveFormatEx, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::mfreadwrite::{
    MFVideoFormat_H264, MFVideoFormat_HEVC, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MPEG_SEQUENCE_HEADER,
};
use crate::types::HRESULT;

unsafe fn input(track: Track, length: u64) -> Result<Input, HRESULT> {
    let mt = receive_com(|out| MFCreateMediaType(out))?;
    let ptr = mt.as_ptr();
    let mut transform: Option<Transform> = None;
    match track.codec {
        Codec::Audio { format, swap, .. } => {
            check_hr(MFInitMediaTypeFromWaveFormatEx(
                ptr,
                format.as_ptr(),
                format.len() as u32,
            ))?;
            if swap > 1 {
                transform = Some(Box::new(move |bytes, _| {
                    if bytes.len() % swap != 0 {
                        return Err(MF_E_INVALID_FILE_FORMAT);
                    }
                    let mut output = bytes.to_vec();
                    for value in output.chunks_exact_mut(swap) {
                        value.reverse();
                    }
                    Ok(output)
                }));
            }
        }
        Codec::Video(video) => {
            let subtype = if video.hevc {
                MFVideoFormat_HEVC
            } else {
                MFVideoFormat_H264
            };
            for (key, value) in [
                (MF_MT_MAJOR_TYPE, MF_MEDIA_TYPE_VIDEO),
                (MF_MT_SUBTYPE, subtype),
            ] {
                check_hr(com_call_slot(
                    ptr,
                    24,
                    &key as *const Guid as u64,
                    &value as *const Guid as u64,
                    0,
                ))?;
            }
            for (key, pair) in [
                (
                    MF_MT_FRAME_SIZE,
                    Some((u32::from(video.width), u32::from(video.height))),
                ),
                (MF_MT_FRAME_RATE, track.frame_rate),
                (MF_MT_PIXEL_ASPECT_RATIO, video.aspect),
            ] {
                if let Some((a, b)) = pair {
                    let packed = (u64::from(a) << 32) | u64::from(b);
                    check_hr(com_call_slot(
                        ptr,
                        22,
                        &key as *const Guid as u64,
                        packed,
                        0,
                    ))?;
                }
            }
            check_hr(com_call_slot(
                ptr,
                26,
                &MF_MT_MPEG_SEQUENCE_HEADER as *const Guid as u64,
                video.sequence.as_ptr() as u64,
                video.sequence.len() as u64,
            ))?;
            transform = Some(Box::new(move |bytes, clean| video.annex_b(bytes, clean)));
        }
    }
    if track.avg_bitrate > 0 {
        check_hr(com_call_slot(
            ptr,
            21,
            &MF_MT_AVG_BITRATE as *const Guid as u64,
            u64::from(track.avg_bitrate),
            0,
        ))?;
    }
    Input::indexed(
        IndexedStream {
            id: track.id,
            samples: track.samples,
            media_type: mt,
        },
        length,
        transform,
    )
}

pub(super) unsafe fn open(stream: &ComPtr, length: u64, movie: Movie) -> Result<ComPtr, HRESULT> {
    let tracks = movie
        .tracks
        .into_iter()
        .map(|track| input(track, length))
        .collect::<Result<Vec<_>, _>>()?;
    create_source(stream, movie.mime, length, tracks)
}
