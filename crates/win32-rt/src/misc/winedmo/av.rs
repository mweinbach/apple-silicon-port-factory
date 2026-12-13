//! Custom AVIO and packet delivery adapted from Wine 12.0-rc2
//! dlls/winedmo/unix_demuxer.c and unixlib.c, Copyright 2024 Rémi Bernon
//! for CodeWeavers, LGPL-2.1-or-later. Field offsets checked with offsetof
//! in FFmpeg 9 headers (libavformat 63, libavcodec 63, libavutil 61).
use super::input::Input;
use super::*;
use crate::misc::mediadecoders::ffmpeg::*;
use std::ffi::CStr;
use std::ptr::null;
use std::sync::OnceLock;
mod formats;

const IO_BUFFER: usize = 32768;
const CTX_INPUT_FORMAT: usize = 8;
const CTX_FLAGS: usize = 128;
const CTX_FORMAT_WHITELIST: usize = 344;
const CTX_IO_OPEN: usize = 448;
const AVIO_BUFFER: usize = 8;
const STREAM_METADATA: usize = 80;
const PACKET_DURATION: usize = 64;
const BSF_PARAMETERS_IN: usize = 24;
const BSF_PARAMETERS_OUT: usize = 32;
const BSF_BASE_IN: usize = 40;
const _: () = assert!(
    EXPECTED_AVFORMAT_MAJOR == 63 && EXPECTED_AVCODEC_MAJOR == 63 && EXPECTED_AVUTIL_MAJOR == 61
);

pub(super) struct Provider {
    ff: &'static FfmpegApi,
    extra: DemuxExtensions,
}

pub(super) fn backend() -> Option<&'static Provider> {
    static API: OnceLock<Option<Provider>> = OnceLock::new();
    API.get_or_init(|| {
        let ff = ffmpeg()?;
        let extra = ff.demux_extensions()?;
        Some(Provider { ff, extra })
    })
    .as_ref()
}

pub(super) unsafe fn supports(mime: &[u8]) -> bool {
    let Some(api) = backend() else {
        return false;
    };
    let format = match mime {
        b"video/mp4" => c"mp4",
        b"video/avi" => c"avi",
        b"audio/wav" => c"wav",
        b"audio/x-ms-wma" | b"video/x-ms-wmv" | b"video/x-ms-asf" => c"asf",
        b"video/mpeg" => c"mpeg",
        b"audio/mp3" => c"mp3",
        _ => return false,
    };
    !(api.ff.av_find_input_format)(format.as_ptr()).is_null()
}

unsafe extern "C" fn read_data(input: Object, out: *mut u8, n: i32) -> i32 {
    if n <= 0 || out.is_null() {
        return -libc::EINVAL;
    }
    match (*input.cast::<Input>()).read(out, n as u32) {
        Ok(0) | Err(END) => AVERROR_EOF,
        Ok(size) => size as i32,
        Err(_) => -libc::EIO,
    }
}

unsafe extern "C" fn seek_data(input: Object, offset: i64, whence: i32) -> i64 {
    let io = &mut *input.cast::<Input>();
    let base = match whence & !0x20000 {
        // Ignore AVSEEK_FORCE.
        AVSEEK_SIZE => return io.length.map_or(-1, |n| n as i64),
        0 => 0,
        1 => io.position,
        2 => {
            if let Some(total) = io.length {
                total
            } else {
                return -1;
            }
        }
        _ => return -1,
    };
    let Some(target) = base.checked_add_signed(offset) else {
        return -1;
    };
    io.seek(target).map_or(-1, |pos| pos as i64)
}
unsafe extern "C" fn reject_external(
    _: Object,
    _: *mut Object,
    _: *const c_char,
    _: i32,
    _: *mut Object,
) -> i32 {
    -libc::EACCES
}

// Ticks in units of 100 ns, rounded toward zero (AV_ROUND_ZERO).
fn ticks(value: i64, base: AvRational) -> i64 {
    if matches!(value, i64::MIN | i64::MAX) {
        return value;
    }
    let scaled = if base.num != 0 && base.den != 0 {
        value as i128 * base.num as i128 * 10_000_000 / base.den as i128
    } else {
        value as i128 * 10
    };
    i64::try_from(scaled).unwrap_or(AV_NOPTS_VALUE)
}

unsafe fn mime(context: Object, url: *const u16) -> Result<&'static str> {
    let fmt: Object = rd(context, CTX_INPUT_FORMAT);
    if fmt.is_null() {
        return Err(FAILED);
    }
    let name = CStr::from_ptr(rd(fmt, 0)).to_bytes();
    for kind in name.split(|&b| b == b',') {
        match kind {
            b"mp4" | b"mov" => return Ok("video/mp4"),
            b"avi" => return Ok("video/avi"),
            b"mpeg" => return Ok("video/mpeg"),
            b"mp3" => return Ok("audio/mp3"),
            b"wav" => return Ok("audio/wav"),
            b"asf" => {
                // The URL determines only which ASF MIME spelling to use.
                let mut last = 0u64;
                if !url.is_null() {
                    for i in 0..32768 {
                        let p = url.wrapping_add(i);
                        if inaccessible(p as usize, 2, false).is_some() {
                            return Err(INVALID);
                        }
                        let unit = p.read_unaligned();
                        if unit == 0 {
                            break;
                        }
                        last = (last >> 16) | ((unit as u64) << 48);
                    }
                }
                return Ok(match last.to_le_bytes() {
                    [b'.', 0, b'w', 0, b'm', 0, b'a', 0] => "audio/x-ms-wma",
                    [b'.', 0, b'w', 0, b'm', 0, b'v', 0] => "video/x-ms-wmv",
                    _ => "video/x-ms-asf",
                });
            }
            _ => {}
        }
    }
    Err(UNSUPPORTED)
}

unsafe fn tag(api: &Provider, stream: Object, name: &CStr) -> Option<String> {
    let metadata: Object = rd(stream, STREAM_METADATA);
    if metadata.is_null() {
        return None;
    }
    let entry = (api.extra.av_dict_get)(metadata, name.as_ptr(), null(), 2);
    if entry.is_null() {
        return None;
    }
    let ptr: *const c_char = rd(entry, 8);
    if ptr.is_null() {
        return None;
    }
    let text = CStr::from_ptr(ptr).to_string_lossy();
    Some(text.chars().take(255).collect())
}

struct Channel {
    base: AvRational,
    filter: Object,
}
pub(super) struct Reader {
    api: &'static Provider,
    input: *mut Input,
    io: Object,
    context: Object,
    opened: bool,
    packet: Object,
    channels: Vec<Channel>,
    draining: Option<usize>,
    flush: Option<usize>,
}

// CheckedOut gives exclusive ownership, including during callbacks. No
// AVIO, format or packet pointer can be accessed on two threads at once.
unsafe impl Send for Reader {}
impl Drop for Reader {
    fn drop(&mut self) {
        unsafe {
            let ff = self.api.ff;
            for channel in &mut self.channels {
                if !channel.filter.is_null() {
                    (self.api.extra.av_bsf_free)(&mut channel.filter);
                }
            }
            (ff.av_packet_free)(&mut self.packet);
            if !self.context.is_null() {
                if self.opened {
                    (ff.avformat_close_input)(&mut self.context);
                } else {
                    (ff.avformat_free_context)(self.context);
                }
            }
            if !self.io.is_null() {
                // The custom AVIO buffer can be replaced during probing.
                // libavformat/avio.h gives the current buffer to the caller.
                let buffer: Object = rd(self.io, AVIO_BUFFER);
                (ff.av_free)(buffer);
                wr(self.io, AVIO_BUFFER, null_mut::<c_void>());
                (ff.avio_context_free)(&mut self.io);
            }
            drop(Box::from_raw(self.input));
        }
    }
}

pub(super) unsafe fn open(
    api: &'static Provider,
    input: Input,
    url: *const u16,
) -> Result<Session> {
    let ff = api.ff;
    let seekable = input.seekable();
    let mut reader = Reader {
        api,
        input: Box::into_raw(Box::new(input)),
        io: null_mut(),
        context: null_mut(),
        opened: false,
        packet: null_mut(),
        channels: Vec::new(),
        draining: None,
        flush: None,
    };
    let buffer = (ff.av_malloc)(IO_BUFFER);
    if buffer.is_null() {
        return Err(NO_MEMORY);
    }
    reader.io = (ff.avio_alloc_context)(
        buffer.cast(),
        IO_BUFFER as i32,
        0,
        reader.input.cast(),
        Some(read_data),
        None,
        if seekable { Some(seek_data) } else { None },
    );
    if reader.io.is_null() {
        (ff.av_free)(buffer);
        return Err(NO_MEMORY);
    }
    reader.context = (ff.avformat_alloc_context)();
    if reader.context.is_null() {
        return Err(NO_MEMORY);
    }
    let ctx = reader.context;
    wr(ctx, AVFORMATCTX_PB_OFF, reader.io);
    wr(ctx, CTX_FLAGS, rd::<i32>(ctx, CTX_FLAGS) | 0x80);
    wr(ctx, CTX_IO_OPEN, reject_external as *const ());
    // Restrict even format probing to the MIME family advertised by this DLL.
    // FormatContext owns format_whitelist and frees it with av_free().
    let allowed = b"mov,mp4,m4a,3gp,3g2,mj2,avi,wav,asf,mpeg,mp3\0";
    let names = (ff.av_malloc)(allowed.len());
    if names.is_null() {
        return Err(NO_MEMORY);
    }
    std::ptr::copy_nonoverlapping(allowed.as_ptr(), names.cast(), allowed.len());
    wr(ctx, CTX_FORMAT_WHITELIST, names);
    if (ff.avformat_open_input)(&mut reader.context, null(), null(), null_mut()) < 0 {
        return Err(FAILED);
    }
    reader.opened = true;
    let ctx = reader.context;
    let mime = mime(ctx, url)?;
    if (ff.avformat_find_stream_info)(ctx, null_mut()) < 0 {
        return Err(FAILED);
    }
    let count = rd::<u32>(ctx, AVFORMATCTX_NB_STREAMS_OFF) as usize;
    if !(1..=4096).contains(&count) {
        return Err(FAILED);
    }
    let streams: *const Object = rd(ctx, AVFORMATCTX_STREAMS_OFF);
    if streams.is_null() {
        return Err(FAILED);
    }
    let mut tracks = Vec::with_capacity(count);
    let mut duration = AV_NOPTS_VALUE;
    for i in 0..count {
        let stream = streams.add(i).read_unaligned();
        if stream.is_null() {
            return Err(FAILED);
        }
        let mut params: Object = rd(stream, AVSTREAM_CODECPAR_OFF);
        if params.is_null() {
            return Err(FAILED);
        }
        let base: AvRational = rd(stream, AVSTREAM_TIME_BASE_OFF);
        duration = duration.max(ticks(rd(stream, AVSTREAM_DURATION_OFF), base));
        reader.channels.push(Channel {
            base,
            filter: null_mut(),
        });
        if rd::<i32>(params, AVCODECPAR_CODEC_ID_OFF) == AV_CODEC_ID_H264 {
            let ext = &api.extra;
            let bsf = (ext.av_bsf_get_by_name)(c"h264_mp4toannexb".as_ptr());
            if bsf.is_null() {
                return Err(UNSUPPORTED);
            }
            if (ext.av_bsf_alloc)(bsf, &mut reader.channels[i].filter) < 0 {
                return Err(NO_MEMORY);
            }
            let filter = reader.channels[i].filter;
            wr(filter, BSF_BASE_IN, base);
            if (ext.avcodec_parameters_copy)(rd(filter, BSF_PARAMETERS_IN), params) < 0
                || (ext.av_bsf_init)(filter) < 0
            {
                return Err(FAILED);
            }
            params = rd(filter, BSF_PARAMETERS_OUT);
        }
        tracks.push(Track {
            format: formats::make(api, stream, params),
            language: tag(api, stream, c"language"),
            title: tag(api, stream, c"title"),
        });
    }
    if duration == AV_NOPTS_VALUE {
        duration = ticks(rd(ctx, AVFORMATCTX_DURATION_OFF), AvRational::default());
    }
    reader.packet = (ff.av_packet_alloc)();
    if reader.packet.is_null() {
        return Err(NO_MEMORY);
    }
    Ok(Session {
        duration,
        mime,
        tracks,
        source: Source::Av(reader),
        pending: None,
    })
}

impl Reader {
    unsafe fn receive(&mut self) -> Result<()> {
        let ff = self.api.ff;
        let ext = &self.api.extra;
        loop {
            (ff.av_packet_unref)(self.packet);
            if let Some(i) = self.draining {
                let filter = self.channels[i].filter;
                match (ext.av_bsf_receive_packet)(filter, self.packet) {
                    0 => return Ok(()),
                    AVERROR_EAGAIN | AVERROR_EOF => self.draining = None,
                    _ => return Err(FAILED),
                }
            }
            if let Some(i) = self.flush {
                let Some(channel) = self.channels.get(i) else {
                    return Err(END);
                };
                self.flush = Some(i + 1);
                if !channel.filter.is_null() {
                    if (ext.av_bsf_send_packet)(channel.filter, null_mut()) < 0 {
                        return Err(FAILED);
                    }
                    self.draining = Some(i);
                }
                continue;
            }
            let rc = (ff.av_read_frame)(self.context, self.packet);
            if rc == AVERROR_EOF {
                self.flush = Some(0);
                continue;
            }
            if rc < 0 {
                return Err(FAILED);
            }
            let i = rd::<i32>(self.packet, AVPACKET_STREAM_INDEX_OFF) as usize;
            let channel = self.channels.get(i).ok_or(FAILED)?;
            if channel.filter.is_null() {
                return Ok(());
            }
            if (ext.av_bsf_send_packet)(channel.filter, self.packet) < 0 {
                return Err(FAILED);
            }
            self.draining = Some(i);
        }
    }

    pub(super) unsafe fn next(&mut self) -> Result<Packet> {
        self.receive()?;
        let p = self.packet;
        let index = rd::<i32>(p, AVPACKET_STREAM_INDEX_OFF) as usize;
        let base = self.channels.get(index).ok_or(FAILED)?.base;
        let size = usize::try_from(rd::<i32>(p, AVPACKET_SIZE_OFF)).map_err(|_| FAILED)?;
        let src: *const u8 = rd(p, AVPACKET_DATA_OFF);
        let mut data = Vec::new();
        if size > 0 {
            if src.is_null() {
                return Err(FAILED);
            }
            data.try_reserve_exact(size).map_err(|_| NO_MEMORY)?;
            data.extend_from_slice(std::slice::from_raw_parts(src, size));
        }
        let packet = Packet {
            stream: index as u32,
            data,
            pts: ticks(rd(p, AVPACKET_PTS_OFF), base),
            dts: ticks(rd(p, AVPACKET_DTS_OFF), base),
            duration: ticks(rd(p, PACKET_DURATION), base),
            key: rd::<i32>(p, AVPACKET_FLAGS_OFF) & AV_PKT_FLAG_KEY != 0,
        };
        (self.api.ff.av_packet_unref)(p);
        Ok(packet)
    }

    pub(super) unsafe fn seek(&mut self, time: i64) -> Result<()> {
        if !(*self.input).seekable() {
            return Err(UNSUPPORTED);
        }
        let us = time / 10;
        let ext = &self.api.extra;
        if (ext.avformat_seek_file)(self.context, -1, 0, us, us, 0) < 0 {
            return Err(FAILED);
        }
        for channel in &self.channels {
            if !channel.filter.is_null() {
                (ext.av_bsf_flush)(channel.filter);
            }
        }
        self.draining = None;
        self.flush = None;
        (self.api.ff.av_packet_unref)(self.packet);
        Ok(())
    }
}
