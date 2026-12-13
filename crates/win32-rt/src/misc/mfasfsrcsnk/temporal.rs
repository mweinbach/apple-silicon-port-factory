//! Presentation-time indexes, Microsoft ASF Specification 01.20.05
//! sections 4.9, 6.1 and 6.2. An index entry is a byte offset relative
//! to a block base. Each track in a block has its own 64-bit base.
//! https://learn.microsoft.com/windows/win32/medfound/asf-index-object

use super::packet;
use crate::com::{guid, Guid};
use crate::misc::mferror::{
    MF_E_ASF_INVALIDDATA, MF_E_ASF_NOINDEX, MF_E_ASF_OUTOFRANGE, MF_E_INVALIDREQUEST,
    MF_E_INVALIDSTREAMNUMBER, MF_E_UNEXPECTED, MF_E_UNSUPPORTED_REPRESENTATION,
};
use crate::misc::wmasf::{
    AsfHeaderInfo, ASF_AUDIO_MEDIA, ASF_HEADER_EXTENSION_OBJECT, ASF_INDEX_OBJECT,
    ASF_SIMPLE_INDEX_OBJECT, ASF_VIDEO_MEDIA,
};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HRESULT};
use std::collections::BTreeMap;

const INVALID: HRESULT = MF_E_ASF_INVALIDDATA;
const PARAMETERS: Guid = guid("d6e229df-35da-11d1-9034-00a0c90349be");
pub(super) const NO_INDEX: HRESULT = 0xc00d_4656u32 as HRESULT;
pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: u64 = 2_000_000;
const TICKS_PER_MS: u64 = 10_000;
const DEFAULT_INTERVAL: u64 = 1000 * TICKS_PER_MS;
const INVALID_OFFSET: u32 = u32::MAX;
type Hr<T> = Result<T, HRESULT>;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub file_id: Guid,
    pub offset: u64,
    pub size: u32,
    pub packets: u64,
    streams: u128,
    video: u128,
    preroll: u64,
    duration: u64,
}

impl Layout {
    pub(super) fn new(info: &AsfHeaderInfo) -> Hr<Self> {
        if info.min_packet_size != info.max_packet_size {
            return Err(MF_E_UNEXPECTED);
        }
        if info.is_protected {
            return Err(MF_E_UNSUPPORTED_REPRESENTATION);
        }
        if !(29..=16 * 1024 * 1024).contains(&info.max_packet_size) || info.streams.is_empty() {
            return Err(INVALID);
        }
        let mut streams = 0u128;
        let mut video = 0u128;
        for stream in &info.streams {
            let n = stream.stream_number;
            if !(1..=127).contains(&n) || streams & (1u128 << n) != 0 {
                return Err(INVALID);
            }
            if stream.stream_type == ASF_VIDEO_MEDIA {
                video |= 1u128 << n;
            } else if stream.stream_type != ASF_AUDIO_MEDIA {
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
            streams |= 1u128 << n;
        }
        let preroll = info.preroll_ms.checked_mul(TICKS_PER_MS).ok_or(INVALID)?;
        let extent = info
            .data_packets_count
            .checked_mul(u64::from(info.max_packet_size))
            .ok_or(INVALID)?;
        let offset = info
            .header_size
            .checked_add(50)
            .and_then(|x| x.checked_add(extent))
            .ok_or(INVALID)?;
        Ok(Self {
            file_id: info.file_id,
            offset,
            size: info.max_packet_size,
            packets: info.data_packets_count,
            video,
            streams,
            preroll,
            duration: info.play_duration_100ns.saturating_sub(preroll),
        })
    }

    pub(super) fn contains(self, id: u16) -> bool {
        (1..=127).contains(&id) && self.streams & (1u128 << id) != 0
    }

    fn kind(self, id: u16) -> u16 {
        if self.video & (1u128 << id) != 0 {
            3
        } else {
            2
        }
    }

    fn valid(self, offset: u64) -> bool {
        let size = u64::from(self.size);
        offset % size == 0 && offset / size < self.packets
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Point {
    pub time: u64,
    pub offset: u64,
    pub payload: u32,
}

#[derive(Default)]
struct Track {
    points: Vec<Point>,
}

impl Track {
    fn before(&self, time: u64) -> Option<Point> {
        let n = self.points.partition_point(|p| p.time <= time);
        n.checked_sub(1).map(|i| self.points[i])
    }
}

pub(super) struct Index {
    pub layout: Layout,
    pub packets: u64,
    step: u64,
    count: u64,
    last_time: u64,
    tracks: BTreeMap<u16, Track>,
}

impl Index {
    pub(super) fn new(layout: Layout, writing: bool) -> Self {
        let mut tracks = BTreeMap::new();
        if writing {
            for id in 1..=127u16 {
                if layout.contains(id) {
                    tracks.insert(id, Track::default());
                }
            }
        }
        Self {
            layout,
            packets: 0,
            step: DEFAULT_INTERVAL,
            count: 0,
            last_time: 0,
            tracks,
        }
    }

    pub(super) fn interval(&self, id: u16) -> Option<u32> {
        self.tracks
            .get(&id)
            .map(|_| (self.step / TICKS_PER_MS) as u32)
    }

    pub(super) fn configure(&mut self, id: u16, enable: bool, ms: u32) -> Hr<()> {
        if self.packets != 0 {
            return Err(MF_E_INVALIDREQUEST);
        }
        if !self.layout.contains(id) {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        if !enable {
            self.tracks.remove(&id);
            return Ok(());
        }
        if ms == 0 {
            return Err(E_INVALIDARG);
        }
        // ASF uses one interval across all stream specifiers.
        if ms != u32::MAX {
            self.step = u64::from(ms) * TICKS_PER_MS;
        }
        self.tracks.entry(id).or_default();
        Ok(())
    }

    pub(super) fn append(&mut self, bytes: &[u8]) -> Hr<()> {
        if bytes.len() != self.layout.size as usize {
            return Err(INVALID);
        }
        let offset = self
            .packets
            .checked_mul(u64::from(self.layout.size))
            .ok_or(INVALID)?;
        let mut numbers = [0u32; 128];
        let mut candidates = Vec::new();
        let mut last = self.last_time;
        // Parse first. A malformed final payload must not commit preceding
        // payloads, advance the packet counter or change the seek result.
        packet::visit(bytes, |stamp, within, expected, data| {
            let id = stamp.stream;
            if !self.layout.contains(id)
                || data.is_empty()
                || expected.is_some_and(|n| within + data.len() > n)
            {
                return Err(INVALID);
            }
            let payload = numbers[id as usize];
            numbers[id as usize] += 1;
            if within != 0 || !self.tracks.contains_key(&id) {
                return Ok(());
            }
            let time = (u64::from(stamp.pts_ms) * TICKS_PER_MS).saturating_sub(self.layout.preroll);
            last = last.max(time);
            if self.layout.kind(id) == 3 && !stamp.clean {
                return Ok(());
            }
            if self.count + candidates.len() as u64 >= MAX_ENTRIES {
                return Err(E_OUTOFMEMORY);
            }
            candidates.push((
                id,
                Point {
                    time,
                    offset,
                    payload,
                },
            ));
            Ok(())
        })?;
        for (id, point) in candidates {
            let points = &mut self.tracks.get_mut(&id).unwrap().points;
            let n = points.partition_point(|p| p.time <= point.time);
            points.insert(n, point);
            self.count += 1;
        }
        self.last_time = last;
        self.packets += 1;
        Ok(())
    }

    pub(super) fn seek(&self, id: u16, time: u64, reverse: bool) -> Hr<Point> {
        let track = self.tracks.get(&id).ok_or(NO_INDEX)?;
        if track.points.is_empty() {
            return Err(NO_INDEX);
        }
        if self.layout.duration > 0 && time > self.layout.duration {
            return Err(MF_E_ASF_OUTOFRANGE);
        }
        if reverse {
            let n = track.points.partition_point(|p| p.time < time);
            // MFASFINDEXER_READ_FOR_REVERSEPLAYBACK_OUTOFDATASEGMENT
            return Ok(track.points.get(n).copied().unwrap_or(Point {
                time: u64::MAX,
                offset: u64::MAX,
                payload: 0,
            }));
        }
        track.before(time).ok_or(MF_E_ASF_OUTOFRANGE)
    }

    pub(super) fn encode(&self) -> Hr<Encoded> {
        if self.count == 0 {
            return Err(MF_E_ASF_NOINDEX);
        }
        let n = self.tracks.len();
        let rows = self
            .last_time
            .div_ceil(self.step)
            .saturating_add(1)
            .max(self.layout.duration.div_ceil(self.step));
        if rows > MAX_ENTRIES / n as u64 {
            return Err(E_OUTOFMEMORY);
        }
        let mut spec = Vec::new();
        spec.extend_from_slice(&((self.step / TICKS_PER_MS) as u32).to_le_bytes());
        spec.extend_from_slice(&(n as u16).to_le_bytes());
        let mut bytes = ASF_INDEX_OBJECT.to_bytes().to_vec();
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&spec);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for &id in self.tracks.keys() {
            spec.extend_from_slice(&id.to_le_bytes());
            spec.extend_from_slice(&self.layout.kind(id).to_le_bytes());
        }
        bytes.extend_from_slice(&spec[6..]);
        let mut blocks = 0u32;
        let mut row = 0;
        let mut offsets = vec![None; n];
        while row < rows {
            let start = bytes.len();
            bytes.resize(start + 4 + 8 * n, 0);
            let first = row;
            let mut bases = vec![None; n];
            while row < rows {
                let mut overflow = false;
                for ((offset, base), track) in
                    offsets.iter_mut().zip(&bases).zip(self.tracks.values())
                {
                    *offset = track.before(row * self.step).map(|p| p.offset);
                    if let (Some(position), Some(base)) = (*offset, *base) {
                        overflow |= position < base || position - base >= u64::from(INVALID_OFFSET);
                    }
                }
                if overflow {
                    break;
                }
                for (i, (&offset, base)) in offsets.iter().zip(&mut bases).enumerate() {
                    let value = if let Some(position) = offset {
                        let b = *base.get_or_insert_with(|| {
                            let p = start + 4 + 8 * i;
                            bytes[p..p + 8].copy_from_slice(&position.to_le_bytes());
                            position
                        });
                        (position - b) as u32
                    } else {
                        INVALID_OFFSET
                    };
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                row += 1;
            }
            bytes[start..start + 4].copy_from_slice(&((row - first) as u32).to_le_bytes());
            blocks += 1;
        }
        bytes[30..34].copy_from_slice(&blocks.to_le_bytes());
        let len = bytes.len() as u64;
        bytes[16..24].copy_from_slice(&len.to_le_bytes());
        let mut parameters = PARAMETERS.to_bytes().to_vec();
        parameters.extend_from_slice(&(24 + spec.len() as u64).to_le_bytes());
        parameters.extend_from_slice(&spec);
        Ok(Encoded { bytes, parameters })
    }
}

pub(super) struct Encoded {
    pub bytes: Vec<u8>,
    parameters: Vec<u8>,
}

impl Encoded {
    // Call only on a fresh native header. An existing third-party header
    // may have additional extension objects and must not be overwritten.
    pub(super) fn add_parameters(&self, header: &mut [u8]) -> Hr<()> {
        let ext = header.len().checked_sub(46).ok_or(INVALID)?;
        if header[ext..ext + 16] != ASF_HEADER_EXTENSION_OBJECT.to_bytes() || ext < 134 {
            return Err(INVALID);
        }
        let count = u32::from_le_bytes(header[24..28].try_into().unwrap());
        // File Properties, one to 127 Stream Properties, Padding and Header Extension.
        if !(4..=130).contains(&count) {
            return Err(INVALID);
        }
        let reserve = super::header::index_reservation(count as usize - 3);
        let pad = ext.checked_sub(reserve).ok_or(INVALID)?;
        let n = self.parameters.len();
        if pad < 134
            || header[pad..pad + 16] != super::header::PADDING.to_bytes()
            || header[pad + 16..pad + 24] != (reserve as u64).to_le_bytes()
            || n > reserve - 24
        {
            return Err(INVALID);
        }
        let original = u64::from_le_bytes(header[70..78].try_into().unwrap());
        let file_size = original
            .checked_add(self.bytes.len() as u64)
            .ok_or(INVALID)?;
        // Use the reserved space before the extension. The final Header
        // Object and the one written before muxing must have the same size.
        header[pad + 16..pad + 24].copy_from_slice(&((reserve - n) as u64).to_le_bytes());
        header.copy_within(ext.., ext - n);
        let ext = ext - n;
        header[ext + 46..].copy_from_slice(&self.parameters);
        header[70..78].copy_from_slice(&file_size.to_le_bytes());
        header[ext + 16..ext + 24].copy_from_slice(&(46 + n as u64).to_le_bytes());
        header[ext + 42..ext + 46].copy_from_slice(&(n as u32).to_le_bytes());
        Ok(())
    }
}

struct Input<'a>(&'a [u8]);
impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Hr<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(INVALID)?;
        self.0 = rest;
        Ok(head)
    }
    fn u16(&mut self) -> Hr<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Hr<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Hr<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

impl Index {
    fn entry(&mut self, id: u16, row: u64, offset: u64) -> Hr<()> {
        if !self.layout.valid(offset) {
            return Err(INVALID);
        }
        let time = row
            .checked_mul(self.step)
            .filter(|n| *n <= i64::MAX as u64)
            .ok_or(INVALID)?;
        self.tracks.entry(id).or_default().points.push(Point {
            time,
            offset,
            payload: 0,
        });
        self.count += 1;
        Ok(())
    }

    fn general(layout: Layout, mut input: Input) -> Hr<Self> {
        let mut index = Self::new(layout, false);
        index.step = u64::from(input.u32()?) * TICKS_PER_MS;
        let n = input.u16()? as usize;
        let blocks = input.u32()?;
        if index.step == 0 || !(1..=127).contains(&n) {
            return Err(INVALID);
        }
        let mut ids = Vec::with_capacity(n);
        for _ in 0..n {
            let id = input.u16()?;
            let kind = input.u16()?;
            if !layout.contains(id) || !(1..=3).contains(&kind) {
                return Err(INVALID);
            }
            if ids.contains(&id) {
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
            ids.push(id);
        }
        let mut row = 0u64;
        let mut bases = vec![0u64; n];
        for _ in 0..blocks {
            let rows = u64::from(input.u32()?);
            if rows == 0 || row + rows > MAX_ENTRIES / n as u64 {
                return Err(INVALID);
            }
            for b in &mut bases {
                *b = input.u64()?;
            }
            for _ in 0..rows {
                for (&base, &id) in bases.iter().zip(&ids) {
                    let relative = input.u32()?;
                    if relative != INVALID_OFFSET {
                        let offset = base.checked_add(u64::from(relative)).ok_or(INVALID)?;
                        index.entry(id, row, offset)?;
                    }
                }
                row += 1;
            }
        }
        if !input.0.is_empty() {
            return Err(INVALID);
        }
        Ok(index)
    }

    fn simple(&mut self, id: u16, mut input: Input) -> Hr<()> {
        if input.take(16)? != self.layout.file_id.to_bytes() {
            return Err(INVALID);
        }
        let step = input.u64()?;
        if step == 0 || step / TICKS_PER_MS > u64::from(u32::MAX) {
            return Err(INVALID);
        }
        if self.count != 0 && self.step != step {
            return Err(MF_E_UNSUPPORTED_REPRESENTATION);
        }
        self.step = step;
        let max_span = input.u32()?;
        let rows = u64::from(input.u32()?);
        if self.count + rows > MAX_ENTRIES {
            return Err(INVALID);
        }
        for row in 0..rows {
            let packet = u64::from(input.u32()?);
            let span = u64::from(input.u16()?);
            if span == 0 || span > u64::from(max_span) || packet + span > self.layout.packets {
                return Err(INVALID);
            }
            self.entry(id, row, packet * u64::from(self.layout.size))?;
        }
        if !input.0.is_empty() {
            return Err(INVALID);
        }
        Ok(())
    }

    pub(super) fn parse(layout: Layout, bytes: &[u8]) -> Hr<Self> {
        let mut stream = Input(bytes);
        let mut videos = (1..=127).filter(|n| layout.video & (1u128 << n) != 0);
        let mut simple = Self::new(layout, false);
        let mut general = None;
        while !stream.0.is_empty() {
            let id = stream.take(16)?;
            let len = stream.u64()?.checked_sub(24).ok_or(INVALID)?;
            let body = Input(stream.take(len as usize)?);
            if id == ASF_INDEX_OBJECT.to_bytes() {
                if general.is_some() {
                    return Err(INVALID);
                }
                general = Some(Self::general(layout, body)?);
            } else if id == ASF_SIMPLE_INDEX_OBJECT.to_bytes() {
                simple.simple(videos.next().ok_or(INVALID)?, body)?;
            }
        }
        let result = general.unwrap_or(simple);
        if result.count == 0 {
            return Err(MF_E_ASF_NOINDEX);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout {
            file_id: guid("01234567-89ab-cdef-0123-456789abcdef"),
            offset: 0,
            size: 64,
            packets: 6,
            streams: 0x12,
            video: 0x10,
            preroll: 0,
            duration: 30_000_000,
        }
    }

    fn feed(index: &mut Index, stream: u16, pts_ms: u32, clean: bool, size: usize) {
        let stamp = packet::Stamp {
            stream,
            pts_ms,
            duration_ms: 10,
            clean,
            object: index.packets as u32,
        };
        let data = vec![0x45; size];
        for packet in packet::encode(stamp, pts_ms, &data, 64).unwrap() {
            index.append(&packet).unwrap();
        }
    }

    #[test]
    fn parameters_reuse_padding_and_preserve_the_first_packet_offset() {
        use super::super::header::{Header, Stats, Stream};
        let file = layout();
        let streams = [(1, ASF_AUDIO_MEDIA), (4, ASF_VIDEO_MEDIA)].map(|(number, kind)| Stream {
            number,
            kind,
            data: vec![0; 24],
            bitrate: 128_000,
        });
        for mask in [1, 2, 3] {
            let mut index = Index::new(file, true);
            for (bit, id) in [(1, 1), (2, 4)] {
                if mask & bit == 0 {
                    index.configure(id, false, 0).unwrap();
                }
            }
            for id in [1, 4] {
                feed(&mut index, id, 0, true, 4);
            }
            let bytes = index.encode().unwrap();
            let mut header = Header::new(file.file_id, &streams, file.size).unwrap();
            let mut stats = Stats::default();
            stats.packets = index.packets;
            header.finish(stats, false).unwrap();
            let before = header.bytes.clone();
            let size = |h: &[u8]| u64::from_le_bytes(h[70..78].try_into().unwrap());
            bytes.add_parameters(&mut header.bytes).unwrap();
            assert_eq!(header.bytes.len(), before.len());
            assert_eq!(&header.bytes[..24], &before[..24]);
            assert_eq!(
                size(&header.bytes),
                size(&before) + bytes.bytes.len() as u64
            );
            assert!(header.bytes.ends_with(&bytes.parameters));
            // Do not overwrite other extension objects on a second patch.
            let patched = header.bytes.clone();
            assert_eq!(bytes.add_parameters(&mut header.bytes), Err(INVALID));
            assert_eq!(header.bytes, patched);
        }
    }

    #[test]
    fn fixed_intervals_follow_first_fragments_and_ignore_predictive_video() {
        let mut index = Index::new(layout(), true);
        feed(&mut index, 1, 0, true, 8); // packet zero
        feed(&mut index, 4, 0, true, 50); // packets 1 + 2
        feed(&mut index, 4, 1000, false, 8);
        feed(&mut index, 1, 1000, true, 8);
        feed(&mut index, 4, 2000, true, 8);
        assert_eq!(index.packets, 6);
        assert_eq!(index.seek(4, 19_999_999, false).unwrap().offset, 64);
        assert_eq!(index.seek(4, 19_999_999, true).unwrap().offset, 320);
        assert_eq!(index.seek(4, 29_999_999, true).unwrap().offset, u64::MAX);
        assert_eq!(index.seek(1, 10_000_000, false).unwrap().offset, 256);
        let encoded = index.encode().unwrap();
        assert_eq!(&encoded.bytes[34..42], &[1, 0, 2, 0, 4, 0, 3, 0]);
        assert_eq!(&encoded.parameters[30..38], &encoded.bytes[34..42]);
        let decoded = Index::parse(layout(), &encoded.bytes).unwrap();
        assert_eq!(decoded.seek(1, 10_000_000, false).unwrap().offset, 256);
        assert_eq!(decoded.seek(4, 19_999_999, false).unwrap().offset, 64);
        assert_eq!(decoded.seek(4, 20_000_000, false).unwrap().offset, 320);
        for end in 0..encoded.bytes.len() {
            assert!(Index::parse(layout(), &encoded.bytes[..end]).is_err());
        }
        let mut corrupt = encoded.bytes;
        let n = corrupt.len();
        corrupt[n - 4..].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(Index::parse(layout(), &corrupt), Err(INVALID)));
    }

    #[test]
    fn large_stream_offsets_require_a_new_block_and_simple_indexes_check_file_id() {
        let mut file = layout();
        file.packets = (1u64 << 26) + 1;
        let mut index = Index::new(file, true);
        index.configure(4, false, 0).unwrap();
        feed(&mut index, 1, 0, true, 1);
        index.packets = 1 << 26;
        feed(&mut index, 1, 1000, true, 1);
        let encoded = index.encode().unwrap();
        assert_eq!(&encoded.bytes[30..34], &2u32.to_le_bytes());
        let parsed = Index::parse(file, &encoded.bytes).unwrap();
        assert_eq!(
            parsed.seek(1, 10_000_000, false).unwrap().offset,
            1u64 << 32
        );
        assert_eq!(parsed.seek(4, 0, false), Err(NO_INDEX));
        let mut simple = ASF_SIMPLE_INDEX_OBJECT.to_bytes().to_vec();
        simple.extend_from_slice(&62u64.to_le_bytes());
        simple.extend_from_slice(&file.file_id.to_bytes());
        simple.extend_from_slice(&DEFAULT_INTERVAL.to_le_bytes());
        simple.extend_from_slice(&2u32.to_le_bytes());
        simple.extend_from_slice(&1u32.to_le_bytes());
        simple.extend_from_slice(&4u32.to_le_bytes());
        simple.extend_from_slice(&2u16.to_le_bytes());
        let from_simple = Index::parse(file, &simple).unwrap();
        assert_eq!(from_simple.seek(4, 0, false).unwrap().offset, 256);
        simple[24] ^= 0x80;
        assert!(matches!(Index::parse(file, &simple), Err(INVALID)));
    }

    #[test]
    fn failures_leave_the_packet_counter_and_sparse_time_range_unchanged() {
        let mut index = Index::new(layout(), true);
        assert_eq!(index.configure(1, true, 0), Err(E_INVALIDARG));
        assert_eq!(index.configure(8, true, 50), Err(MF_E_INVALIDSTREAMNUMBER));
        assert_eq!(index.append(&[0; 64]), Err(INVALID));
        assert_eq!(index.packets, 0);
        feed(&mut index, 4, 1000, true, 2);
        assert_eq!(index.seek(4, 0, false), Err(MF_E_ASF_OUTOFRANGE));
        assert_eq!(index.configure(4, false, 0), Err(MF_E_INVALIDREQUEST));
        let encoded = index.encode().unwrap();
        let parsed = Index::parse(layout(), &encoded.bytes).unwrap();
        assert_eq!(parsed.seek(4, 0, false), Err(MF_E_ASF_OUTOFRANGE));
        assert_eq!(parsed.seek(4, 10_000_000, false).unwrap().offset, 0);
    }
}
