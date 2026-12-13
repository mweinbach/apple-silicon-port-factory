//! Win64 WAVEFORMATEX and MFVIDEOFORMAT construction adapted from Wine
//! 12.0-rc2 dlls/winedmo/unix_media_type.c. Copyright 2024 Rémi Bernon for
//! CodeWeavers, LGPL-2.1-or-later. FFmpeg 9 offsets checked with offsetof.
use super::*;
use crate::misc::mfplat::representations::VideoFormat;

const CODEC_TAG: usize = 8;
const PIXEL_FORMAT: usize = 44;
const BIT_RATE: usize = 48;
const PARAM_ASPECT: usize = 80;
const BLOCK_ALIGN: usize = 156;
const STREAM_ASPECT: usize = 72;
const STREAM_FPS: usize = 88;

fn subtype(tag: u32) -> Guid {
    Guid {
        d1: tag,
        ..guid("00000000-0000-0010-8000-00aa00389b71")
    }
}

unsafe fn audio(api: &Provider, params: Object, id: i32, extra: &[u8]) -> Option<Vec<u8>> {
    let ext = &api.extra;
    let layout: AvChannelLayout = rd(params, AVCODECPAR_CH_LAYOUT_OFF);
    let channels = u16::try_from(layout.nb_channels.max(1)).ok()?;
    let mask = if layout.order == 1 {
        layout.u_and_opaque[0] as u32
    } else {
        0
    };
    let rate = u32::try_from(rd::<i32>(params, AVCODECPAR_SAMPLE_RATE_OFF)).ok()?;
    let bits = match (ext.av_get_bits_per_sample)(id) {
        0 => rd::<i32>(params, AVCODECPAR_BITS_PER_CODED_SAMPLE_OFF),
        b => b,
    };
    let bits = u16::try_from(bits).ok()?;
    let align = match rd::<i32>(params, BLOCK_ALIGN) {
        0 => u16::try_from(bits as u32 * channels as u32 / 8).ok()?,
        n => u16::try_from(n).ok()?,
    };
    let bytes = match rd::<i64>(params, BIT_RATE) / 8 {
        0 => rate.checked_mul(align as u32)?,
        n => u32::try_from(n).ok()?,
    };
    let tags = [
        (ext.avformat_get_riff_audio_tags)(),
        (ext.avformat_get_mov_audio_tags)(),
        null(),
    ];
    let code = (ext.av_codec_get_tag)(tags.as_ptr(), id);
    let extended = id != AV_CODEC_ID_AAC && (code >= 0xffff || (channels > 2 && mask != 0));
    let (tag, offset) = if id == AV_CODEC_ID_AAC {
        (0x1610, 30)
    }
    // HEAACWAVEINFO
    else if extended {
        (0xfffe, 40)
    } else if code != 0 {
        (code as u16, 18)
    } else {
        return None;
    };
    // The WinMM structures are packed to one-byte alignment.
    let tail = match id {
        86058 => 22, // MPEG1WAVEFORMAT
        AV_CODEC_ID_MP3 => 12,
        86023 => 4,          // MSAUDIO1WAVEFORMAT
        86024 => 10,         // WMAUDIO2WAVEFORMAT
        86052..=86054 => 18, // WMAUDIO3WAVEFORMAT
        _ => 0,
    };
    let size = offset + extra.len().max(tail);
    let cb = u16::try_from(size - 18).ok()?;
    let mut out = vec![0u8; size];
    out[..2].copy_from_slice(&tag.to_le_bytes());
    out[2..4].copy_from_slice(&channels.to_le_bytes());
    out[4..8].copy_from_slice(&rate.to_le_bytes());
    out[8..12].copy_from_slice(&bytes.to_le_bytes());
    out[12..14].copy_from_slice(&align.to_le_bytes());
    out[14..16].copy_from_slice(&bits.to_le_bytes());
    out[16..18].copy_from_slice(&cb.to_le_bytes());
    if extended {
        out[20..24].copy_from_slice(&mask.to_le_bytes());
        out.as_mut_ptr()
            .add(24)
            .cast::<Guid>()
            .write_unaligned(subtype(code));
    }
    out[offset..offset + extra.len()].copy_from_slice(extra);
    Some(out)
}

fn raw_subtype(pixel: i32) -> Option<Guid> {
    let code = match pixel {
        AV_PIX_FMT_YUV420P | AV_PIX_FMT_YUVJ420P => u32::from_le_bytes(*b"I420"),
        1 => u32::from_le_bytes(*b"YUY2"),
        15 => u32::from_le_bytes(*b"UYVY"),
        121 => 22, // D3DFMT_X8R8G8B8
        26 => 32,  // D3DFMT_A8B8G8R8
        28 => 21,  // D3DFMT_A8R8G8B8
        3 => 20,   // D3DFMT_R8G8B8
        23 => u32::from_le_bytes(*b"NV12"),
        24 => u32::from_le_bytes(*b"NV21"),
        158 => u32::from_le_bytes(*b"P010"),
        37 => 23, // D3DFMT_R5G6B5
        39 => 24, // D3DFMT_X1R5G5B5
        20 => 41, // D3DFMT_P8
        _ => return None,
    };
    Some(subtype(code))
}

fn ratio(q: AvRational) -> Option<[u32; 2]> {
    (q.num > 0 && q.den > 0).then_some([q.num as u32, q.den as u32])
}

unsafe fn video(
    api: &Provider,
    stream: Object,
    params: Object,
    id: i32,
    extra: &[u8],
) -> Option<Vec<u8>> {
    let ext = &api.extra;
    let tag = rd::<u32>(params, CODEC_TAG);
    let format = match id {
        1 => guid("e436eb81-524f-11ce-9f53-0020af0ba770"),
        13 => raw_subtype(rd(params, PIXEL_FORMAT))?,
        AV_CODEC_ID_H264 => subtype(u32::from_le_bytes(*b"H264")),
        AV_CODEC_ID_VP9 => subtype(u32::from_le_bytes(*b"VP90")),
        _ if tag != 0 => subtype(tag),
        _ => {
            let tags = [
                (ext.avformat_get_riff_video_tags)(),
                (ext.avformat_get_mov_video_tags)(),
                null(),
            ];
            let tag = (ext.av_codec_get_tag)(tags.as_ptr(), id);
            if tag == 0 {
                return None;
            }
            subtype(tag)
        }
    };
    let size = std::mem::size_of::<VideoFormat>() + extra.len();
    let header = VideoFormat {
        size: u32::try_from(size).ok()?,
        width: u32::try_from(rd::<i32>(params, AVCODECPAR_WIDTH_OFF)).ok()?,
        height: u32::try_from(rd::<i32>(params, AVCODECPAR_HEIGHT_OFF)).ok()?,
        aspect: ratio(rd(stream, STREAM_ASPECT))
            .or_else(|| ratio(rd(params, PARAM_ASPECT)))
            .unwrap_or([1, 1]),
        fps: ratio(rd(stream, STREAM_FPS)).unwrap_or([0, 0]),
        subtype: format,
        ..VideoFormat::default()
    };
    let mut bytes = vec![0u8; size];
    bytes
        .as_mut_ptr()
        .cast::<VideoFormat>()
        .write_unaligned(header);
    bytes[std::mem::size_of::<VideoFormat>()..].copy_from_slice(extra);
    Some(bytes)
}

pub(super) unsafe fn make(
    api: &Provider,
    stream: Object,
    params: Object,
) -> Option<(Guid, Vec<u8>)> {
    if params.is_null() {
        return None;
    }
    let id: i32 = rd(params, AVCODECPAR_CODEC_ID_OFF);
    let len = usize::try_from(rd::<i32>(params, AVCODECPAR_EXTRADATA_SIZE_OFF)).ok()?;
    let ptr: *const u8 = rd(params, AVCODECPAR_EXTRADATA_OFF);
    let extra = if len == 0 {
        &[][..]
    } else {
        if ptr.is_null() || len > 16 * 1024 * 1024 {
            return None;
        }
        std::slice::from_raw_parts(ptr, len)
    };
    match rd::<i32>(params, AVCODECPAR_CODEC_TYPE_OFF) {
        AVMEDIA_TYPE_AUDIO => audio(api, params, id, extra).map(|v| (AUDIO, v)),
        AVMEDIA_TYPE_VIDEO => video(api, stream, params, id, extra).map(|v| (VIDEO, v)),
        _ => None,
    }
}
