//! Persistent WMA packet decoder for the private winegstreamer instance.
//! Additional AVCodecContext offsets verified using offsetof with the
//! FFmpeg 9 SDK. libavcodec owns the context's layout and padded extra data.
use super::*;
use crate::misc::mediadecoders::ffmpeg::*;
use crate::types::{E_FAIL, E_OUTOFMEMORY};
use std::ptr::{null, null_mut};

const INVALID_DATA: HRESULT = 0xc00d36cbu32 as HRESULT;
const BIT_RATE: usize = 56;
const TIME_BASE: usize = 92;
const BLOCK_ALIGNMENT: usize = 380;
const CODED_BITS: usize = 648;
const _: () = assert!(
    EXPECTED_AVCODEC_MAJOR == 63 && EXPECTED_AVUTIL_MAJOR == 61 && EXPECTED_SWRESAMPLE_MAJOR == 7
);

pub(super) struct Decoder {
    ff: &'static FfmpegApi,
    swr: &'static SwResampleApi,
    context: Object,
    frame: Object,
    packet: Object,
    bits: u16,
    channels: u16,
    rate: u32,
    output_format: i32,
    next_time: Option<i64>,
}
// Every access, including draining and resets, is serialized by the instance.
unsafe impl Send for Decoder {}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            (self.ff.av_packet_free)(&mut self.packet);
            (self.ff.av_frame_free)(&mut self.frame);
            (self.ff.avcodec_free_context)(&mut self.context);
        }
    }
}

pub(super) fn available() -> bool {
    ffmpeg().is_some_and(|ff| ff.swresample.is_some() && ff.has_decoder(86024))
}

impl Decoder {
    pub(super) unsafe fn new(
        input: &AudioStreamSpec,
        out: &AudioStreamSpec,
    ) -> Result<Self, HRESULT> {
        if input.channels == 0
            || input.channels > 8
            || input.sample_rate == 0
            || input.sample_rate > i32::MAX as u32
            || input.block_align == 0
            || input.extra_data.len() > 65535
            || out.channels != input.channels
            || out.sample_rate != input.sample_rate
        {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let id = match input.format_tag {
            WAVE_FORMAT_MSAUDIO1 => 86023,
            WAVE_FORMAT_WMAUDIO2 => 86024,
            WAVE_FORMAT_WMAUDIO3 => 86053,
            WAVE_FORMAT_WMAUDIO_LOSSLESS => 86054,
            _ => return Err(MF_E_INVALIDMEDIATYPE),
        };
        let format = match (out.format_tag, out.bits_per_sample) {
            (WAVE_FORMAT_PCM, 8) => AV_SAMPLE_FMT_U8,
            (WAVE_FORMAT_PCM, 16) => AV_SAMPLE_FMT_S16,
            (WAVE_FORMAT_PCM, 24) => AV_SAMPLE_FMT_S32,
            (WAVE_FORMAT_IEEE_FLOAT, 32) => AV_SAMPLE_FMT_FLT,
            _ => return Err(MF_E_INVALIDMEDIATYPE),
        };
        let ff = ffmpeg().ok_or(E_FAIL)?;
        let swr = ff.swresample.as_ref().ok_or(E_FAIL)?;
        let codec = (ff.avcodec_find_decoder)(id);
        if codec.is_null() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let ctx = (ff.avcodec_alloc_context3)(codec);
        if ctx.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let decoder = Self {
            ff,
            swr,
            context: ctx,
            frame: (ff.av_frame_alloc)(),
            packet: (ff.av_packet_alloc)(),
            bits: out.bits_per_sample,
            channels: out.channels,
            rate: out.sample_rate,
            output_format: format,
            next_time: None,
        };
        if decoder.frame.is_null() || decoder.packet.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        wr(ctx, BIT_RATE, i64::from(input.avg_bytes_per_sec) * 8);
        wr(ctx, AVCODECCTX_SAMPLE_RATE_OFF, input.sample_rate as i32);
        wr(ctx, BLOCK_ALIGNMENT, i32::from(input.block_align));
        wr(ctx, CODED_BITS, i32::from(input.bits_per_sample));
        wr(
            ctx,
            TIME_BASE,
            AvRational {
                num: 1,
                den: 10_000_000,
            },
        );
        wr(ctx, AVCODECCTX_THREAD_COUNT_OFF, 1i32);
        (ff.av_channel_layout_default)(
            field_ptr_mut(ctx, AVCODECCTX_CH_LAYOUT_OFF),
            i32::from(input.channels),
        );
        if !input.extra_data.is_empty() {
            let len = input.extra_data.len();
            let extra = (ff.av_mallocz)(len + AV_INPUT_BUFFER_PADDING_SIZE);
            if extra.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            std::ptr::copy_nonoverlapping(input.extra_data.as_ptr(), extra.cast(), len);
            wr(ctx, AVCODECCTX_EXTRADATA_OFF, extra);
            wr(ctx, AVCODECCTX_EXTRADATA_SIZE_OFF, len as i32);
        }
        if (ff.avcodec_open2)(ctx, codec, null_mut()) < 0 {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        Ok(decoder)
    }

    unsafe fn copy_frame(&self, bytes: &mut Vec<u8>) -> Result<(), HRESULT> {
        let frame = self.frame;
        let count: i32 = rd(frame, AVFRAME_NB_SAMPLES_OFF);
        let layout: AvChannelLayout = rd(frame, AVFRAME_CH_LAYOUT_OFF);
        let rate: i32 = rd(frame, AVFRAME_SAMPLE_RATE_OFF);
        if count <= 0 || layout.nb_channels != self.channels as i32 || rate != self.rate as i32 {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let decoded: *const *const u8 = rd(frame, AVFRAME_EXTENDED_DATA_OFF);
        if decoded.is_null() {
            return Err(INVALID_DATA);
        }
        // Conversion is at equal sample rate and channel layout. Planar
        // input is packed into the negotiated interleaved destination.
        let source_format: i32 = rd(frame, AVFRAME_FORMAT_OFF);
        let mut converter = null_mut();
        let rc = (self.swr.swr_alloc_set_opts2)(
            &mut converter,
            &layout,
            self.output_format,
            rate,
            &layout,
            source_format,
            rate,
            0,
            null_mut(),
        );
        if rc < 0 || converter.is_null() {
            (self.swr.swr_free)(&mut converter);
            return Err(E_FAIL);
        }
        let size = count as usize
            * self.channels as usize
            * if self.bits == 24 { 4 } else { self.bits / 8 } as usize;
        let mut converted = Vec::<u8>::new();
        if converted.try_reserve_exact(size).is_err() {
            (self.swr.swr_free)(&mut converter);
            return Err(E_OUTOFMEMORY);
        }
        converted.resize(size, 0);
        let mut out = converted.as_mut_ptr();
        let result = if (self.swr.swr_init)(converter) < 0 {
            -1
        } else {
            (self.swr.swr_convert)(converter, &mut out, count, decoded, count)
        };
        (self.swr.swr_free)(&mut converter);
        if result != count {
            return Err(INVALID_DATA);
        }
        bytes.try_reserve(size).map_err(|_| E_OUTOFMEMORY)?;
        if self.bits == 24 {
            for value in converted.chunks_exact(4) {
                bytes.extend_from_slice(&value[1..]);
            }
        } else {
            bytes.extend_from_slice(&converted);
        }
        Ok(())
    }

    pub(super) unsafe fn decode(
        &mut self,
        packet: Option<&[u8]>,
        time: Option<i64>,
    ) -> Result<Option<Block>, HRESULT> {
        let ff = self.ff;
        let ptr = if let Some(input) = packet {
            if input.is_empty() || input.len() > i32::MAX as usize {
                return Err(E_INVALIDARG);
            }
            (ff.av_packet_unref)(self.packet);
            if (ff.av_new_packet)(self.packet, input.len() as i32) < 0 {
                return Err(E_OUTOFMEMORY);
            }
            let dst: *mut u8 = rd(self.packet, AVPACKET_DATA_OFF);
            std::ptr::copy_nonoverlapping(input.as_ptr(), dst, input.len());
            wr(
                self.packet,
                AVPACKET_PTS_OFF,
                time.unwrap_or(AV_NOPTS_VALUE),
            );
            self.packet.cast_const()
        } else {
            null()
        };
        let rc = (ff.avcodec_send_packet)(self.context, ptr);
        (ff.av_packet_unref)(self.packet);
        if rc == AVERROR_EOF && packet.is_none() {
            return Ok(None);
        }
        if rc < 0 {
            return Err(INVALID_DATA);
        }
        if self.next_time.is_none() {
            self.next_time = time;
        }
        let mut bytes = Vec::new();
        let mut pts = None;
        loop {
            let rc = (ff.avcodec_receive_frame)(self.context, self.frame);
            if matches!(rc, AVERROR_EAGAIN | AVERROR_EOF) {
                break;
            }
            if rc < 0 {
                return Err(INVALID_DATA);
            }
            let frame_time = rd::<i64>(self.frame, AVFRAME_PTS_OFF);
            if bytes.is_empty() && frame_time != AV_NOPTS_VALUE {
                pts = Some(frame_time);
            }
            let result = self.copy_frame(&mut bytes);
            (ff.av_frame_unref)(self.frame);
            result?;
        }
        if bytes.is_empty() {
            return Ok(None);
        }
        let frames = (bytes.len() / (self.bits as usize / 8 * self.channels as usize)) as i64;
        let duration = frames * 10_000_000 / self.rate as i64;
        let start = pts.or(self.next_time);
        self.next_time = start.and_then(|p| p.checked_add(duration));
        Ok(Some(Block {
            bytes,
            time: start,
            duration,
        }))
    }
}
