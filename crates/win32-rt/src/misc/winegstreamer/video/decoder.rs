//! Single-frame IV50 decoder. This codec has one display frame per packet
//! and no reordered frames. Retain the decoded AVFrame across media type
//! changes, allowing callers to renegotiate the size without replaying input.
use super::*;
use crate::misc::mediadecoders::ffmpeg::*;
const INDEO5: i32 = 112;
const INVALID_STREAM_DATA: HRESULT = 0xc00d_36cbu32 as HRESULT;
// offsetof(AVCodecContext, ...) in the checked FFmpeg 9 SDK.
const CODEC_TAG: usize = 28;
const PKT_TIMEBASE: usize = 92;
const WIDTH: usize = 112;
const HEIGHT: usize = 116;
const _: () = assert!(
    EXPECTED_AVCODEC_MAJOR == 63 && EXPECTED_AVUTIL_MAJOR == 61 && EXPECTED_SWSCALE_MAJOR == 10
);

pub(super) struct Decoder {
    ff: &'static FfmpegApi,
    sws: &'static SwScaleApi,
    context: Object,
    frame: Object,
    packet: Object,
}
// FFmpeg state is never shared between instances and every operation on
// this instance runs under the transform's lock.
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

impl Decoder {
    pub unsafe fn new(size: Dimensions) -> Result<Self, HRESULT> {
        let ff = ffmpeg().ok_or(E_FAIL)?;
        let sws = ff.swscale.as_ref().ok_or(E_FAIL)?;
        let codec = (ff.avcodec_find_decoder)(INDEO5);
        if codec.is_null() {
            return Err(E_FAIL);
        }
        let context = (ff.avcodec_alloc_context3)(codec);
        if context.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let decoder = Self {
            ff,
            sws,
            context,
            frame: (ff.av_frame_alloc)(),
            packet: (ff.av_packet_alloc)(),
        };
        if decoder.frame.is_null() || decoder.packet.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        wr(context, CODEC_TAG, IV50.d1);
        wr(
            context,
            PKT_TIMEBASE,
            AvRational {
                num: 1,
                den: 10_000_000,
            },
        );
        wr(context, AVCODECCTX_THREAD_COUNT_OFF, 1i32);

        wr(context, WIDTH, size.width as i32);
        wr(context, HEIGHT, size.height as i32);
        if (ff.avcodec_open2)(context, codec, null_mut()) < 0 {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        Ok(decoder)
    }

    pub unsafe fn submit(
        &mut self,
        bytes: &[u8],
        time: Option<i64>,
    ) -> Result<Option<Dimensions>, HRESULT> {
        if bytes.is_empty() || bytes.len() > i32::MAX as usize {
            return Err(E_INVALIDARG);
        }
        let ff = self.ff;
        if (ff.av_new_packet)(self.packet, bytes.len() as i32) < 0 {
            return Err(E_OUTOFMEMORY);
        }
        let dst: *mut u8 = rd(self.packet, AVPACKET_DATA_OFF);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        wr(
            self.packet,
            AVPACKET_PTS_OFF,
            time.unwrap_or(AV_NOPTS_VALUE),
        );
        let rc = (ff.avcodec_send_packet)(self.context, self.packet);
        (ff.av_packet_unref)(self.packet);
        if rc < 0 {
            return Err(INVALID_STREAM_DATA);
        }
        let rc = (ff.avcodec_receive_frame)(self.context, self.frame);
        if rc == AVERROR_EAGAIN {
            return Ok(None);
        }
        if rc < 0 {
            return Err(INVALID_STREAM_DATA);
        }
        let width = rd::<u32>(self.frame, AVFRAME_WIDTH_OFF);
        let height = rd::<u32>(self.frame, AVFRAME_HEIGHT_OFF);
        let size = Dimensions::new(((width as u64) << 32) | height as u64);
        if size.is_err() {
            (ff.av_frame_unref)(self.frame);
        }
        size.map(Some)
    }

    pub unsafe fn render(&self, layout: Layout) -> Result<Vec<u8>, HRESULT> {
        let planes: [*const u8; 8] = rd(self.frame, AVFRAME_DATA_OFF);
        let lines: [i32; 8] = rd(self.frame, AVFRAME_LINESIZE_OFF);
        let format: i32 = rd(self.frame, AVFRAME_FORMAT_OFF);
        if planes[0].is_null() {
            return Err(INVALID_STREAM_DATA);
        }
        layout.convert(self.sws, format, planes, lines)
    }
    pub unsafe fn consume(&mut self) {
        (self.ff.av_frame_unref)(self.frame);
    }
}
