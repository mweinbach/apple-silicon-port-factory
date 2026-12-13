//! Seekable, self-contained ISO base media file input. Only metadata boxes
//! are kept during indexing. Sample bytes remain on the IMFByteStream.
//! ISO/IEC 14496-12 sections 4, 8.1, 8.3, 8.4, 8.6–8.8 and 8.15.

mod codec;
mod fragments;
mod sample_table;

use crate::misc::mferror::{
    MF_E_INVALID_FILE_FORMAT as INVALID, MF_E_UNSUPPORTED_BYTESTREAM_TYPE as UNSUPPORTED,
};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use codec::read_description;
pub(super) use codec::Codec;
use fragments::{Defaults, Fragment};
use std::collections::HashMap;
use std::ops::Range;

type Hr<T> = Result<T, HRESULT>;
type Kind = [u8; 4];
// Keep allocations proportional to actual file contents and bound the index
// even for small files with malicious constant-size sample counts.
const MAX_BOX: u64 = 64 * 1024 * 1024;
const MAX_TRACKS: usize = 64;
const MAX_SAMPLES: usize = (256 * 1024 * 1024) / std::mem::size_of::<Sample>();

#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Hr<&'a [u8]> {
        let (slice, rest) = self.0.split_at_checked(n).ok_or(INVALID)?;
        self.0 = rest;
        Ok(slice)
    }

    fn skip(&mut self, n: usize) -> Hr<()> {
        self.take(n).map(|_| ())
    }

    fn byte(&mut self) -> Hr<u8> {
        Ok(self.take(1)?[0])
    }
    fn word(&mut self) -> Hr<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn kind(&mut self) -> Hr<Kind> {
        Ok(self.take(4)?.try_into().unwrap())
    }
    fn dword(&mut self) -> Hr<u32> {
        Ok(u32::from_be_bytes(self.kind()?))
    }
    fn qword(&mut self) -> Hr<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn full(&mut self) -> Hr<(u8, u32)> {
        let value = self.dword()?;
        Ok(((value >> 24) as u8, value & 0x00ff_ffff))
    }

    fn time(&mut self, version: u8) -> Hr<u64> {
        match version {
            0 => Ok(u64::from(self.dword()?)),
            1 => self.qword(),
            _ => Err(INVALID),
        }
    }

    fn skip_dates(&mut self) -> Hr<()> {
        match self.full()?.0 {
            0 => self.skip(8),
            1 => self.skip(16),
            _ => Err(INVALID),
        }
    }
}

#[derive(Clone, Copy)]
struct Atom<'a> {
    kind: Kind,
    data: &'a [u8],
}

struct Boxes<'a>(Vec<Atom<'a>>);

impl<'a> Boxes<'a> {
    fn parse(bytes: &'a [u8]) -> Hr<Self> {
        let mut entries = Vec::new();
        let mut r = Reader(bytes);
        while !r.0.is_empty() {
            if entries.len() >= 65_536 {
                return Err(E_OUTOFMEMORY);
            }
            let length = r.dword()?;
            let kind = r.kind()?;
            let bytes = match length {
                0 => r.0.len() as u64,
                1 => r.qword()?.checked_sub(16).ok_or(INVALID)?,
                _ => u64::from(length.checked_sub(8).ok_or(INVALID)?),
            };
            entries.push(Atom {
                kind,
                data: r.take(usize::try_from(bytes).map_err(|_| INVALID)?)?,
            });
        }
        Ok(Self(entries))
    }

    fn all(&self, kind: Kind) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.0
            .iter()
            .filter(move |v| v.kind == kind)
            .map(|v| v.data)
    }

    fn optional(&self, kind: &Kind) -> Hr<Option<&'a [u8]>> {
        let mut matching = self.all(*kind);
        let first = matching.next();
        if matching.next().is_some() {
            return Err(INVALID);
        }
        Ok(first)
    }

    fn one(&self, kind: &Kind) -> Hr<&'a [u8]> {
        self.optional(kind)?.ok_or(INVALID)
    }

    fn children(&self, kind: &Kind) -> Hr<Self> {
        Self::parse(self.one(kind)?)
    }
}

use super::IndexedSample as Sample;

#[derive(Clone, Copy)]
struct Edit {
    start: i64,
    media_time: i64,
    end: i64,
}

pub(super) struct Track {
    pub id: u32,
    pub codec: Codec,
    pub samples: Vec<Sample>,
    pub frame_rate: Option<(u32, u32)>,
    pub avg_bitrate: u32,
    scale: u32,
    edit: Option<Edit>,
    decode_shift: i64,
    next_dts: i64,
}

pub(super) struct Movie {
    pub tracks: Vec<Track>,
    pub mime: &'static str,
}

fn ticks(time: i64, scale: u32) -> Hr<i64> {
    if scale == 0 {
        return Err(INVALID);
    }
    let value = (i128::from(time) * 10_000_000).div_euclid(i128::from(scale));
    i64::try_from(value).map_err(|_| INVALID)
}

fn edit_list(trak: &Boxes<'_>, scale: u32) -> Hr<Option<Edit>> {
    let Some(edts) = trak.optional(b"edts")? else {
        return Ok(None);
    };
    let entries = Boxes::parse(edts)?;
    let Some(data) = entries.optional(b"elst")? else {
        return Ok(None);
    };
    let mut r = Reader(data);
    let (version, _) = r.full()?;
    let count = r.dword()?;
    if count == 0 {
        return Ok(None);
    }
    // A leading empty edit gives the track's movie start time. A single
    // subsequent rate-one edit maps movie time to media time.
    if count > 2 {
        return Err(UNSUPPORTED);
    }
    let mut start = 0;
    for i in 0..count {
        let length = ticks(i64::try_from(r.time(version)?).map_err(|_| INVALID)?, scale)?;
        let time = match version {
            0 => i64::from(r.dword()? as i32),
            _ => r.qword()? as i64,
        };
        if r.dword()? != 0x10000 {
            return Err(UNSUPPORTED);
        }
        if time == -1 && i == 0 && count == 2 {
            start = length;
        } else if time >= 0 && i + 1 == count {
            let end = if length == 0 {
                i64::MAX
            } else {
                start.checked_add(length).ok_or(INVALID)?
            };
            return Ok(Some(Edit {
                start,
                media_time: time,
                end,
            }));
        } else {
            return Err(UNSUPPORTED);
        }
    }
    Err(INVALID)
}

fn rational(num: u64, den: u64) -> Option<(u32, u32)> {
    if num == 0 || den == 0 {
        return None;
    }
    let (mut a, mut b) = (num, den);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Some((u32::try_from(num / a).ok()?, u32::try_from(den / a).ok()?))
}

struct Budget {
    remaining: usize,
}

// A data-reference index of 1 selects the first dref entry. Verify that
// it actually refers to this file before treating stco as local offsets.
fn self_contained(minf: &Boxes<'_>) -> Hr<()> {
    let dinf = minf.children(b"dinf")?;
    let mut dref = Reader(dinf.one(b"dref")?);
    if dref.dword()? != 0 {
        return Err(UNSUPPORTED);
    }
    let count = dref.dword()?;
    let entries = Boxes::parse(dref.0)?;
    if count as usize != entries.0.len() || count == 0 {
        return Err(INVALID);
    }
    let first = &entries.0[0];
    if first.kind != *b"url " || first.data != [0, 0, 0, 1] {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

impl Budget {
    fn reserve(&mut self, samples: &mut Vec<Sample>, count: u32) -> Hr<()> {
        self.remaining = self
            .remaining
            .checked_sub(count as usize)
            .ok_or(E_OUTOFMEMORY)?;
        samples
            .try_reserve(count as usize)
            .map_err(|_| E_OUTOFMEMORY)
    }
}

impl Track {
    fn read(bytes: &[u8], scale: u32, budget: &mut Budget) -> Hr<Option<Self>> {
        let trak = Boxes::parse(bytes)?;
        let mdia = trak.children(b"mdia")?;
        let mut handler = Reader(mdia.one(b"hdlr")?);
        handler.skip(8)?;
        let video = match &handler.kind()? {
            b"vide" => true,
            b"soun" => false,
            _ => return Ok(None),
        };
        let mut tkhd = Reader(trak.one(b"tkhd")?);
        tkhd.skip_dates()?;
        let id = tkhd.dword()?;
        let mut mdhd = Reader(mdia.one(b"mdhd")?);
        mdhd.skip_dates()?;
        let media_scale = mdhd.dword()?;
        if id == 0 || media_scale == 0 {
            return Err(INVALID);
        }
        let minf = mdia.children(b"minf")?;
        self_contained(&minf)?;
        let stbl = minf.children(b"stbl")?;
        if stbl.optional(b"senc")?.is_some() || stbl.optional(b"saiz")?.is_some() {
            return Err(UNSUPPORTED);
        }
        let codec = read_description(stbl.one(b"stsd")?, video)?;
        let edit = edit_list(&trak, scale)?;
        let mut track = Self {
            id,
            codec,
            scale: media_scale,
            edit,
            samples: Vec::new(),
            next_dts: 0,
            decode_shift: 0,
            frame_rate: None,
            avg_bitrate: 0,
        };
        track.read_table(&stbl, budget)?;
        Ok(Some(track))
    }

    fn append(&mut self, offset: u64, size: u32, duration: u32, delta: i64, clean: bool) -> Hr<()> {
        if size == 0
            || duration == 0
            || u64::from(size) > MAX_BOX
            || self
                .codec
                .pcm_block()
                .is_some_and(|block| size % block != 0)
        {
            return Err(INVALID);
        }
        let pts = self.next_dts.checked_add(delta).ok_or(INVALID)?;
        self.samples.push(Sample {
            offset,
            size,
            clean,
            pts,
            dts: self.next_dts,
            duration: i64::from(duration),
        });
        self.next_dts = self
            .next_dts
            .checked_add(i64::from(duration))
            .ok_or(INVALID)?;
        Ok(())
    }

    fn finish(&mut self, payloads: &[Range<u64>]) -> Hr<()> {
        let mut total = 0u64;
        let mut raw_duration = 0u64;
        let mut previous = None;
        let mut end = 0i64;
        let (shift, limit) = if let Some(edit) = self.edit {
            (
                edit.start
                    .checked_sub(ticks(edit.media_time, self.scale)?)
                    .ok_or(INVALID)?,
                edit.end,
            )
        } else {
            (0, i64::MAX)
        };
        let convert = |time: i64| ticks(time, self.scale)?.checked_add(shift).ok_or(INVALID);
        for sample in &mut self.samples {
            let index = payloads.partition_point(|p| p.end <= sample.offset);
            let payload = payloads.get(index).ok_or(INVALID)?;
            if sample.offset < payload.start
                || sample
                    .offset
                    .checked_add(u64::from(sample.size))
                    .ok_or(INVALID)?
                    > payload.end
            {
                return Err(INVALID);
            }
            if previous.is_some_and(|prev| prev > sample.dts) {
                return Err(INVALID);
            }
            let next = sample.dts.checked_add(sample.duration).ok_or(INVALID)?;
            previous = Some(next);
            raw_duration = raw_duration
                .checked_add(sample.duration as u64)
                .ok_or(INVALID)?;
            let start = convert(sample.dts)?;
            sample.dts = convert(sample.dts.checked_sub(self.decode_shift).ok_or(INVALID)?)?;
            sample.pts = convert(sample.pts)?;
            sample.duration = convert(next)?.checked_sub(start).ok_or(INVALID)?;
            if sample.duration <= 0 {
                return Err(INVALID);
            }
            total += u64::from(sample.size);
            end = end.max(sample.pts.checked_add(sample.duration).ok_or(INVALID)?);
        }
        if self.codec.is_video() {
            self.frame_rate = rational(
                self.samples.len() as u64 * u64::from(self.scale),
                raw_duration,
            );
        }
        // Trim complete audio priming packets outside the edit. Preserve
        // decode-order video preroll for frame reordering and reference frames.
        let video = self.codec.is_video();
        self.samples
            .retain(|s| s.pts < limit && (video || s.pts + s.duration > 0));
        if self.samples.is_empty() || end <= 0 {
            return Err(INVALID);
        }
        for s in &mut self.samples {
            if s.pts + s.duration > limit {
                s.duration = limit.checked_sub(s.pts).ok_or(INVALID)?;
            }
        }
        self.avg_bitrate =
            ((u128::from(total) * 80_000_000 / end as u128).min(u128::from(u32::MAX))) as u32;
        Ok(())
    }
}

pub(super) fn recognizes(header: &[u8]) -> bool {
    matches!(
        header.get(4..8),
        Some(b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide" | b"skip")
    )
}

pub(super) fn parse(length: u64, mut read: impl FnMut(u64, &mut [u8]) -> Hr<()>) -> Hr<Movie> {
    let mut budget = Budget {
        remaining: MAX_SAMPLES,
    };
    let mut offset = 0u64;
    let mut payloads = Vec::new();
    let mut tracks = Vec::new();
    let mut defaults: HashMap<u32, Defaults> = HashMap::new();
    let mut three_gp = false;
    let mut found = false;
    while offset < length {
        if length - offset < 8 {
            return Err(INVALID);
        }
        let mut header = [0u8; 8];
        read(offset, &mut header)?;
        let mut r = Reader(&header);
        let size = r.dword()?;
        let kind = r.kind()?;
        let (head, size) = match size {
            0 => (8, length - offset),
            1 => {
                if length - offset < 16 {
                    return Err(INVALID);
                }
                read(offset + 8, &mut header)?;
                (16, u64::from_be_bytes(header))
            }
            _ => (8, u64::from(size)),
        };
        if size < head || size > length - offset {
            return Err(INVALID);
        }
        let data = offset + head;
        let end = offset + size;
        match &kind {
            b"ftyp" => {
                if size - head < 8 {
                    return Err(INVALID);
                }
                read(data, &mut header)?;
                three_gp = &header[0..3] == b"3gp";
            }
            b"mdat" => {
                if payloads.len() >= MAX_SAMPLES {
                    return Err(E_OUTOFMEMORY);
                }
                payloads.push(data..end);
            }
            b"moov" | b"moof" => {
                if size - head > MAX_BOX {
                    return Err(E_OUTOFMEMORY);
                }
                let mut bytes = vec![0; (size - head) as usize];
                read(data, &mut bytes)?;
                let boxes = Boxes::parse(&bytes)?;
                if kind == *b"moov" {
                    if found {
                        return Err(INVALID);
                    }
                    found = true;
                    let mut mvhd = Reader(boxes.one(b"mvhd")?);
                    mvhd.skip_dates()?;
                    let scale = mvhd.dword()?;
                    if scale == 0 {
                        return Err(INVALID);
                    }
                    for raw in boxes.all(*b"trak") {
                        if tracks.len() >= MAX_TRACKS {
                            return Err(UNSUPPORTED);
                        }
                        if let Some(track) = Track::read(raw, scale, &mut budget)? {
                            if tracks.iter().any(|t: &Track| t.id == track.id) {
                                return Err(INVALID);
                            }
                            tracks.push(track);
                        }
                    }
                    if let Some(mvex) = boxes.optional(b"mvex")? {
                        defaults = Defaults::parse(mvex)?;
                    }
                } else {
                    if !found {
                        return Err(UNSUPPORTED);
                    }
                    Fragment::append(&boxes, offset, &mut tracks, &defaults, &mut budget)?;
                }
            }
            _ => {}
        }
        offset = end;
    }
    if !found || payloads.is_empty() {
        return Err(INVALID);
    }
    if tracks.is_empty() {
        return Err(UNSUPPORTED);
    }
    for t in &mut tracks {
        t.finish(&payloads)?;
    }
    let video = tracks.iter().any(|t| t.codec.is_video());
    let mime = match (video, three_gp) {
        (true, true) => "video/3gpp",
        (false, true) => "audio/3gpp",
        (true, false) => "video/mp4",
        (false, false) => "audio/mp4",
    };
    Ok(Movie { tracks, mime })
}

#[cfg(test)]
mod tests;
