//! Movie-fragment defaults, absolute decode times and per-sample trun fields.
//! Resolve relative offsets against the data base specified by tfhd.

use super::{Boxes, Budget, HashMap, Hr, Reader, Track, INVALID, UNSUPPORTED};

#[derive(Clone, Copy)]
pub(super) struct Defaults {
    description: u32,
    duration: u32,
    size: u32,
    flags: u32,
}

impl Defaults {
    pub(super) fn parse(data: &[u8]) -> Hr<HashMap<u32, Self>> {
        let mut out = HashMap::new();
        let boxes = Boxes::parse(data)?;
        for trex in boxes.all(*b"trex") {
            let mut r = Reader(trex);
            r.skip(4)?;
            let id = r.dword()?;
            let defaults = Self {
                description: r.dword()?,
                duration: r.dword()?,
                size: r.dword()?,
                flags: r.dword()?,
            };
            if out.insert(id, defaults).is_some() {
                return Err(INVALID);
            }
        }
        Ok(out)
    }
}

pub(super) struct Fragment {
    base: u64,
    offset: u64,
    defaults: Defaults,
}

fn optional(r: &mut Reader<'_>, enabled: u32, fallback: u32) -> Hr<u32> {
    if enabled == 0 {
        Ok(fallback)
    } else {
        r.dword()
    }
}

impl Fragment {
    pub(super) fn append(
        moof: &Boxes<'_>,
        start: u64,
        tracks: &mut [Track],
        defaults: &HashMap<u32, Defaults>,
        budget: &mut Budget,
    ) -> Hr<()> {
        let mut prior_end = start;
        for raw in moof.all(*b"traf") {
            let traf = Boxes::parse(raw)?;
            if traf.optional(b"senc")?.is_some() || traf.optional(b"saiz")?.is_some() {
                return Err(UNSUPPORTED);
            }
            let mut r = Reader(traf.one(b"tfhd")?);
            let (_, flags) = r.full()?;
            let id = r.dword()?;
            let track = tracks
                .iter_mut()
                .find(|track| track.id == id)
                .ok_or(UNSUPPORTED)?;
            let mut base_types = *defaults.get(&id).ok_or(INVALID)?;
            let base = if flags & 1 != 0 {
                r.qword()?
            } else if flags & 0x20000 != 0 {
                start
            } else {
                prior_end
            };
            base_types.description = optional(&mut r, flags & 2, base_types.description)?;
            if base_types.description != 1 {
                return Err(UNSUPPORTED);
            }
            base_types.duration = optional(&mut r, flags & 8, base_types.duration)?;
            base_types.size = optional(&mut r, flags & 0x10, base_types.size)?;
            base_types.flags = optional(&mut r, flags & 0x20, base_types.flags)?;
            if let Some(tfdt) = traf.optional(b"tfdt")? {
                let mut t = Reader(tfdt);
                let (version, _) = t.full()?;
                track.next_dts = i64::try_from(t.time(version)?).map_err(|_| INVALID)?;
            }
            let mut fragment = Self {
                base,
                offset: base,
                defaults: base_types,
            };
            for data in traf.all(*b"trun") {
                if flags & 0x10000 != 0 {
                    return Err(INVALID);
                }
                fragment.run(data, track, budget)?;
            }
            prior_end = fragment.offset;
        }
        Ok(())
    }

    fn run(&mut self, data: &[u8], track: &mut Track, budget: &mut Budget) -> Hr<()> {
        let mut r = Reader(data);
        let (version, flags) = r.full()?;
        if version > 1 || flags & 0x404 == 0x404 {
            return Err(INVALID);
        }
        let count = r.dword()?;
        if flags & 1 != 0 {
            let relative = i64::from(r.dword()? as i32);
            self.offset = self.base.checked_add_signed(relative).ok_or(INVALID)?;
        }
        let first_flags = optional(&mut r, flags & 4, self.defaults.flags)?;
        let fields = (flags & 0xf00).count_ones() as usize;
        if r.0.len() != fields * 4 * count as usize {
            return Err(INVALID);
        }
        budget.reserve(&mut track.samples, count)?;
        for n in 0..count {
            let duration = optional(&mut r, flags & 0x100, self.defaults.duration)?;
            let size = optional(&mut r, flags & 0x200, self.defaults.size)?;
            let base = if n == 0 {
                first_flags
            } else {
                self.defaults.flags
            };
            let sample_flags = optional(&mut r, flags & 0x400, base)?;
            let composition = optional(&mut r, flags & 0x800, 0)?;
            let delta = if version == 1 {
                i64::from(composition as i32)
            } else {
                i64::from(composition)
            };
            let clean = sample_flags & 0x10000 == 0 && (sample_flags >> 24) & 3 != 1;
            track.append(self.offset, size, duration, delta, clean)?;
            self.offset = self.offset.checked_add(u64::from(size)).ok_or(INVALID)?;
        }
        Ok(())
    }
}
