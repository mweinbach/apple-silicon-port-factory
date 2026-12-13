//! Seekable ASF media source. Microsoft ASF Specification 01.20.05,
//! sections 3.2, 3.3 and 5. Validate the full header, then retain packet
//! spans so that requests read from the caller's original byte stream.

use super::*;
use crate::com::ComPtr;
use crate::misc::mf::{open_indexed_stream, IndexedSample, IndexedStream};
use crate::misc::mferror::{MF_E_ASF_UNSUPPORTED_STREAM_TYPE, MF_E_UNSUPPORTED_REPRESENTATION};
use crate::misc::mfplat::byte_stream::Reader;
use crate::misc::wmasf::{
    ASF_DATA_OBJECT, ASF_FILE_PROPERTIES_OBJECT, ASF_HEADER_OBJECT, ASF_NO_ERROR_CORRECTION,
    ASF_STREAM_PROPERTIES_OBJECT,
};
use std::collections::BTreeMap;

type Hr<T> = Result<T, HRESULT>;
const INVALID: HRESULT = MF_E_ASF_INVALIDDATA;
const AUDIO_SPREAD: Guid = guid("bfc3cd50-618f-11cf-8bb2-00aa00b4e220");
const MAX_FRAGMENTS: usize = 2_000_000;
const MAX_SAMPLE: usize = 64 << 20;
const MAX_PACKET: u32 = 16 * 1024 * 1024;
pub(super) const MAX_SCAN: u64 =
    (header::MAX_HEADER + header::DATA_HEADER) as u64 + MAX_PACKET as u64 * MAX_FRAGMENTS as u64;

fn qword(bytes: &[u8], pos: usize) -> Hr<u64> {
    Ok(u64::from_le_bytes(
        bytes.get(pos..pos + 8).ok_or(INVALID)?.try_into().unwrap(),
    ))
}

fn dword(bytes: &[u8], pos: usize) -> Hr<u32> {
    Ok(u32::from_le_bytes(
        bytes.get(pos..pos + 4).ok_or(INVALID)?.try_into().unwrap(),
    ))
}

pub(super) fn validate_children(bytes: &[u8], decoding: bool) -> Hr<()> {
    if bytes.len() < ASF_MIN_HEADER_SIZE {
        return Err(INVALID);
    }
    let mut files = 0;
    let mut tail = &bytes[ASF_MIN_HEADER_SIZE..];
    for _ in 0..dword(bytes, 24)? {
        let size = qword(tail, 16)? as usize;
        if !(24..=tail.len()).contains(&size) {
            return Err(INVALID);
        }
        let object = &tail[..size];
        tail = &tail[size..];
        if object[..16] == ASF_FILE_PROPERTIES_OBJECT.to_bytes() {
            files += 1;
            if size < 104 {
                return Err(INVALID);
            }
        } else if object[..16] == ASF_STREAM_PROPERTIES_OBJECT.to_bytes() {
            if size < 78 {
                return Err(INVALID);
            }
            let format_len = dword(object, 64)? as usize;
            let error_len = dword(object, 68)? as usize;
            if size != 78 + format_len + error_len {
                return Err(INVALID);
            }
            let flags = u16::from_le_bytes([object[72], object[73]]);
            let correction = &object[40..56];
            // A span of one is already in playback order. Larger spans need
            // a separate deinterleaving pass before exposing access units.
            let plain = correction == ASF_NO_ERROR_CORRECTION.to_bytes()
                || (correction == AUDIO_SPREAD.to_bytes()
                    && error_len >= 7
                    && object[78 + format_len] == 1);
            if decoding && (!plain || flags & 0x8000 != 0) {
                log::warn!("ASF source rejects encrypted or interleaved stream data");
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
        }
    }
    if files != 1 || !tail.is_empty() {
        return Err(INVALID);
    }
    Ok(())
}

unsafe fn metadata(reader: &Reader) -> Hr<(AsfHeaderInfo, u64)> {
    let mut prefix = [0; ASF_MIN_HEADER_SIZE];
    if reader.length < prefix.len() as u64 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    reader.read(0, &mut prefix)?;
    if prefix[..16] != ASF_HEADER_OBJECT.to_bytes() {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    let size = parse_asf_header_size(&prefix)?;
    if size > header::MAX_HEADER as u64 || size + header::DATA_HEADER as u64 > reader.length {
        return Err(INVALID);
    }
    let mut bytes = vec![0; size as usize];
    reader.read(0, &mut bytes)?;
    validate_children(&bytes, true)?;
    let info = parse_asf_header(&bytes)?;
    if info.streams.is_empty() || !(29..=MAX_PACKET).contains(&info.min_packet_size) {
        return Err(INVALID);
    }
    if info.is_protected || info.max_packet_size != info.min_packet_size {
        log::warn!("ASF source requires unprotected, fixed-size packets");
        return Err(MF_E_UNSUPPORTED_REPRESENTATION);
    }
    let mut data = [0; header::DATA_HEADER];
    reader.read(size, &mut data)?;
    if data[..16] != ASF_DATA_OBJECT.to_bytes() || data[24..40] != info.file_id.to_bytes() {
        return Err(INVALID);
    }
    let bytes = qword(&data, 16)?;
    let packets = qword(&data, 40)?;
    let packet_size = u64::from(info.max_packet_size);
    let first = size + data.len() as u64;
    let available = reader.length - first;
    // A finite, seekable capture of broadcast output has no length or packet
    // count in its header. Only accept a whole number of complete packets.
    let count = if info.flags & 1 != 0 && packets == 0 && info.data_packets_count == 0 {
        if available % packet_size != 0 {
            return Err(INVALID);
        }
        available / packet_size
    } else {
        let extent = packets.checked_mul(packet_size).ok_or(INVALID)?;
        if extent > available
            || bytes != extent + data.len() as u64
            || info.data_packets_count != packets
            || info.file_size > reader.length
            || info.file_size < first + extent
        {
            return Err(INVALID);
        }
        packets
    };
    if count == 0 || count > MAX_FRAGMENTS as u64 {
        return Err(INVALID);
    }
    Ok((info, count))
}

struct Partial {
    stamp: packet::Stamp,
    expected: usize,
    received: usize,
    spans: Vec<(u64, u64)>,
}

struct Track {
    stream: IndexedStream,
    audio: bool,
    pcm: Option<(u32, u16)>,
    pending: Option<Partial>,
}

impl Track {
    fn push(
        &mut self,
        stamp: packet::Stamp,
        offset: usize,
        size: Option<usize>,
        physical: u64,
        len: usize,
    ) -> Hr<Option<Partial>> {
        if len == 0 {
            return Err(INVALID);
        }
        if offset == 0 {
            if self.pending.is_some() || size.is_some_and(|n| n > MAX_SAMPLE) {
                return Err(INVALID);
            }
            self.pending = Some(Partial {
                stamp,
                expected: size.unwrap_or(len),
                received: 0,
                spans: Vec::new(),
            });
        }
        let object = self.pending.as_mut().ok_or(INVALID)?;
        if object.stamp.object != stamp.object
            || offset != object.received
            || size.is_some_and(|n| n != object.expected || stamp.pts_ms != object.stamp.pts_ms)
            || len > object.expected - offset
        {
            return Err(INVALID);
        }
        object.spans.push((physical, len as u64));
        object.received += len;
        Ok(if object.received == object.expected {
            self.pending.take()
        } else {
            None
        })
    }

    fn complete(&mut self, object: Partial, offset: u64, preroll: u64) -> Hr<()> {
        let pts = (i64::from(object.stamp.pts_ms) - preroll as i64) * 10_000;
        let duration = if let Some((rate, block)) = self.pcm {
            if block == 0 || rate == 0 || object.expected % block as usize != 0 {
                return Err(INVALID);
            }
            (object.expected as i64 * 10_000_000) / i64::from(rate)
        } else {
            i64::from(object.stamp.duration_ms) * 10_000
        };
        if let Some(prev) = self.stream.samples.last_mut() {
            if prev.duration == 0 && pts > prev.pts {
                prev.duration = pts - prev.pts;
            }
        }
        self.stream.samples.push(IndexedSample {
            offset,
            size: object.expected as u32,
            pts,
            dts: pts,
            duration,
            clean: self.audio || object.stamp.clean,
        });
        Ok(())
    }
}

pub(crate) unsafe fn open_asf_stream(stream: *mut c_void) -> Hr<ComPtr> {
    let reader = Reader::open(stream)?;
    let (info, count) = metadata(&reader)?;
    if info.preroll_ms > u32::MAX as u64 {
        return Err(INVALID);
    }
    let profile = build_profile_from_asf_info(&info)?;
    let mut tracks = BTreeMap::new();
    for (id, media_type) in formats::media(profile.as_ptr(), false)? {
        let spec = info
            .streams
            .iter()
            .find(|s| s.stream_number == id)
            .ok_or(INVALID)?;
        let audio = spec.stream_type == ASF_AUDIO_MEDIA;
        if !audio && spec.stream_type != ASF_VIDEO_MEDIA {
            log::warn!("ASF media source cannot expose the stream type on stream {id}");
            return Err(MF_E_ASF_UNSUPPORTED_STREAM_TYPE);
        }
        let data = &spec.type_specific_data;
        let pcm =
            if audio && data.len() >= 16 && matches!(u16::from_le_bytes([data[0], data[1]]), 1 | 3)
            {
                Some((dword(data, 8)?, u16::from_le_bytes([data[12], data[13]])))
            } else {
                None
            };
        tracks.insert(
            id,
            Track {
                stream: IndexedStream {
                    id: u32::from(id),
                    media_type,
                    samples: Vec::new(),
                },
                audio,
                pcm,
                pending: None,
            },
        );
    }
    let mut spans = Vec::new();
    let mut logical = 0u64;
    let mut physical = info.header_size + header::DATA_HEADER as u64;
    let size = info.max_packet_size as usize;
    let mut remaining = count as usize;
    let batch = ((1 << 20) / size).max(1).min(remaining);
    let mut data = vec![0u8; batch * size];
    let mut fragments = 0;
    while remaining != 0 {
        let n = batch.min(remaining);
        let chunk = &mut data[..n * size];
        reader.read(physical, chunk)?;
        for bytes in chunk.chunks_exact(size) {
            packet::visit(bytes, |stamp, offset, expected, fragment| {
                fragments += 1;
                if fragments > MAX_FRAGMENTS {
                    return Err(INVALID);
                }
                let start =
                    physical + (fragment.as_ptr() as usize - bytes.as_ptr() as usize) as u64;
                let track = tracks.get_mut(&stamp.stream).ok_or(INVALID)?;
                if let Some(mut object) =
                    track.push(stamp, offset, expected, start, fragment.len())?
                {
                    let pos = logical;
                    logical += object.expected as u64;
                    spans.append(&mut object.spans);
                    track.complete(object, pos, info.preroll_ms)?;
                }
                Ok(())
            })?;
            physical += size as u64;
        }
        remaining -= n;
    }
    let mut result = Vec::with_capacity(tracks.len());
    for mut track in tracks.into_values() {
        if track.pending.is_some() {
            return Err(INVALID);
        }
        let last = track.stream.samples.last_mut().ok_or(INVALID)?;
        if last.duration == 0 && info.play_duration_100ns != 0 {
            let end = i64::try_from(info.play_duration_100ns).map_err(|_| INVALID)?
                - (info.preroll_ms * 10_000) as i64;
            last.duration = end.saturating_sub(last.pts).max(0);
        }
        result.push(track.stream);
    }
    let length = reader.length;
    let payloads = reader.payload_stream(spans)?;
    open_indexed_stream(payloads.as_ptr(), "video/x-ms-asf", length, result)
}
