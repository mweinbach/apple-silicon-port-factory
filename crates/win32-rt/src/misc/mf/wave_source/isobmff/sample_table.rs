//! Expand stsc + stco/co64 + stsz/stz2 into byte ranges in decode order.
//! Validate run lengths against the declared sample count before indexing.

use super::{Boxes, Budget, Hr, Reader, Track, INVALID, UNSUPPORTED};

struct Sizes<'a> {
    count: u32,
    fixed: u32,
    bits: u8,
    bytes: Reader<'a>,
    nibble: Option<u8>,
}

impl<'a> Sizes<'a> {
    fn parse(table: &Boxes<'a>) -> Hr<Self> {
        let (mut bytes, fixed, bits) = match (table.optional(b"stsz")?, table.optional(b"stz2")?) {
            (Some(data), None) => {
                let mut r = Reader(data);
                r.skip(4)?;
                let size = r.dword()?;
                (r, size, if size == 0 { 32 } else { 0 })
            }
            (None, Some(data)) => {
                let mut r = Reader(data);
                r.skip(7)?;
                let bits = r.byte()?;
                if !matches!(bits, 4 | 8 | 16) {
                    return Err(INVALID);
                }
                (r, 0, bits)
            }
            _ => return Err(INVALID),
        };
        let count = bytes.dword()?;
        let needed = (u64::from(count) * u64::from(bits)).div_ceil(8);
        if needed != bytes.0.len() as u64 {
            return Err(INVALID);
        }
        Ok(Self {
            count,
            fixed,
            bits,
            bytes,
            nibble: None,
        })
    }

    fn next(&mut self) -> Hr<u32> {
        match self.bits {
            0 => Ok(self.fixed),
            4 => match self.nibble.take() {
                Some(value) => Ok(u32::from(value)),
                None => {
                    let value = self.bytes.byte()?;
                    self.nibble = Some(value & 15);
                    Ok(u32::from(value >> 4))
                }
            },
            8 => Ok(u32::from(self.bytes.byte()?)),
            16 => Ok(u32::from(self.bytes.word()?)),
            _ => self.bytes.dword(),
        }
    }
}

fn entries(bytes: &[u8], width: usize) -> Hr<(u8, u32, Reader<'_>)> {
    let mut r = Reader(bytes);
    let (version, _) = r.full()?;
    let count = r.dword()?;
    if (count as usize).checked_mul(width).ok_or(INVALID)? != r.0.len() {
        return Err(INVALID);
    }
    Ok((version, count, r))
}

struct Runs<'a> {
    values: Reader<'a>,
    signed: bool,
    remaining: u32,
    value: i64,
}

impl<'a> Runs<'a> {
    fn parse(data: &'a [u8], total: u32, composition: bool) -> Hr<Self> {
        let (version, _, values) = entries(data, 8)?;
        if version > u8::from(composition) {
            return Err(INVALID);
        }
        let mut check = values;
        let mut count = 0u32;
        while !check.0.is_empty() {
            let length = check.dword()?;
            if length == 0 {
                return Err(INVALID);
            }
            count = count.checked_add(length).ok_or(INVALID)?;
            check.skip(4)?;
        }
        if count != total {
            return Err(INVALID);
        }
        Ok(Self {
            values,
            signed: version == 1,
            remaining: 0,
            value: 0,
        })
    }

    fn next(&mut self) -> Hr<i64> {
        if self.remaining == 0 {
            self.remaining = self.values.dword()?;
            let raw = self.values.dword()?;
            self.value = if self.signed {
                i64::from(raw as i32)
            } else {
                i64::from(raw)
            };
        }
        self.remaining -= 1;
        Ok(self.value)
    }
}

impl Track {
    pub(super) fn read_table(&mut self, table: &Boxes<'_>, budget: &mut Budget) -> Hr<()> {
        let mut sizes = Sizes::parse(table)?;
        let mut times = Runs::parse(table.one(b"stts")?, sizes.count, false)?;
        let mut offsets = table
            .optional(b"ctts")?
            .map(|data| Runs::parse(data, sizes.count, true))
            .transpose()?;
        let (_, mappings, mut map) = entries(table.one(b"stsc")?, 12)?;
        let (wide, chunks, mut positions) =
            match (table.optional(b"stco")?, table.optional(b"co64")?) {
                (Some(data), None) => {
                    let (_, count, r) = entries(data, 4)?;
                    (false, count, r)
                }
                (None, Some(data)) => {
                    let (_, count, r) = entries(data, 8)?;
                    (true, count, r)
                }
                _ => return Err(INVALID),
            };
        let mut keyframes = table
            .optional(b"stss")?
            .map(|data| entries(data, 4).map(|(_, _, r)| r))
            .transpose()?;
        if sizes.count == 0 {
            return if chunks == 0 && mappings == 0 {
                Ok(())
            } else {
                Err(INVALID)
            };
        }
        if mappings == 0 || mappings > chunks || chunks > sizes.count {
            return Err(INVALID);
        }
        let mut next_run = map.dword()?;
        if next_run != 1 {
            return Err(INVALID);
        }
        let mut per_chunk = 0;
        let mut index = 0u32;
        let mut next_sync = None;
        // In a QuickTime PCM track stsz often counts individual frames.
        // A COM media sample for every audio frame would exhaust the index
        // after only a few minutes. Coalesce only consecutive, equally timed
        // frames in one chunk. Keep explicit packet tables and edits intact.
        let pcm_frames = self.codec.pcm_block() == Some(sizes.fixed)
            && offsets.is_none()
            && keyframes.is_none()
            && self.edit.is_none_or(|e| e.media_time == 0)
            && times.values.0.len() == 8
            && times.values.0[4..] == 1u32.to_be_bytes();
        if !pcm_frames {
            budget.reserve(&mut self.samples, sizes.count)?;
        }
        for chunk in 1..=chunks {
            if chunk == next_run {
                per_chunk = map.dword()?;
                if per_chunk == 0 {
                    return Err(INVALID);
                }
                if map.dword()? != 1 {
                    return Err(UNSUPPORTED);
                }
                if !map.0.is_empty() {
                    next_run = map.dword()?;
                    if next_run <= chunk || next_run > chunks {
                        return Err(INVALID);
                    }
                }
            }
            if per_chunk > sizes.count - index {
                return Err(INVALID);
            }
            let mut offset = if wide {
                positions.qword()?
            } else {
                u64::from(positions.dword()?)
            };
            if pcm_frames {
                const FRAMES_PER_PACKET: u32 = 1024;
                budget.reserve(&mut self.samples, per_chunk.div_ceil(FRAMES_PER_PACKET))?;
                let mut remaining = per_chunk;
                while remaining != 0 {
                    let frames = remaining.min(FRAMES_PER_PACKET);
                    let bytes = sizes.fixed.checked_mul(frames).ok_or(INVALID)?;
                    self.append(offset, bytes, frames, 0, true)?;
                    offset = offset.checked_add(u64::from(bytes)).ok_or(INVALID)?;
                    remaining -= frames;
                }
                index += per_chunk;
                continue;
            }
            for _ in 0..per_chunk {
                let clean = if let Some(sync) = keyframes.as_mut() {
                    if next_sync.is_none() && !sync.0.is_empty() {
                        let n = sync.dword()?;
                        if n <= index || n > sizes.count {
                            return Err(INVALID);
                        }
                        next_sync = Some(n);
                    }
                    if next_sync == Some(index + 1) {
                        next_sync = None;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                };
                let size = sizes.next()?;
                let duration = times.next()? as u32;
                let delta = offsets.as_mut().map(Runs::next).transpose()?.unwrap_or(0);
                // Signed ctts can place a presentation timestamp before the
                // nominal decode time. Shift decode times together to keep
                // every reference available before its presentation time.
                self.decode_shift = self.decode_shift.max(-delta);
                self.append(offset, size, duration, delta, clean)?;
                index += 1;
                offset = offset.checked_add(u64::from(size)).ok_or(INVALID)?;
            }
        }
        if index != sizes.count
            || !map.0.is_empty()
            || next_sync.is_some()
            || keyframes.is_some_and(|r| !r.0.is_empty())
        {
            return Err(INVALID);
        }
        Ok(())
    }
}
