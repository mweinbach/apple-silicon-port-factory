//! Compare all stages and reachable slots of one operation. The compiler
//! cannot tell when different registers end up naming the same storage.

use super::record::Check;
use dxil_metal::{
    native_dxil::{Binding, ResourceKind},
    DescriptorRangeType as Class, ShaderStage,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    Read,
    Attachment(u8),
    Uav,
    // Even if two writable arguments name the same Metal view, only
    // repeated accesses through the very same argument may overlap.
    Ordered(Binding),
    AtomicRead,
    AtomicUav,
    CoherentWords,
    TextureUav(u64, ShaderStage),
    CoherentTexture(u64),
    CoherentAtomicTexture(u64),
    AtomicTexture(u64),
    // Physical slot address. The same slot may be used many times, but
    // two distinct UAVs cannot name the same word in a dispatch.
    Counter(u64),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Space {
    Buffer,
    Texture(usize, u32),
}

#[derive(Default)]
pub(super) struct Aliases {
    buffers: bool,
    textures: bool,
    spans: Vec<(Space, u64, u64, Mode)>,
    pub(super) projection: Option<super::mip::Selection>,
    pub(super) inactive: Option<super::inactive::Selection>,
}

impl Aliases {
    pub fn for_group(group: &[Check]) -> Self {
        // Only collect spans where incompatible paths could meet. For example,
        // sampling a large texture array and writing a raw output needs neither
        // a mip walk nor a sort. A single non-indexed view cannot overlap itself.
        if let [c] = group {
            if c.access.count == Some(1) && !c.access.counter {
                return Self::default();
            }
        }
        let (mut check_buffers, mut buffer_write, mut ordered_buffer, mut textures) =
            (false, false, false, false);
        for c in group {
            let a = &c.access;
            if a.kind.texture_component().is_some() {
                textures |= a.write || a.globally_coherent || a.raster_ordered;
            } else if a.class != Class::Sampler {
                // Even ordinary raw and structured pointers must not alias
                // an SRV or CBV with a write. Pure non-atomic raw/structured
                // UAV groups use just one access mode and need no sort.
                check_buffers |= a.class != Class::Uav
                    || a.atomic
                    || a.counter
                    || a.globally_coherent
                    || matches!(a.kind, ResourceKind::TypedBuffer { .. });
                buffer_write |= a.write || a.counter || a.globally_coherent;
                // Keep ordered members distinct even on a read-only path.
                ordered_buffer |= a.raster_ordered;
            }
        }
        Self {
            buffers: ordered_buffer || check_buffers && buffer_write,
            textures,
            ..Self::default()
        }
    }

    pub fn buffer(&mut self, start: u64, end: u64, mode: Mode) {
        if self.buffers {
            self.spans.push((Space::Buffer, start, end, mode));
        }
    }

    // Record fixed inputs first. A single shader access can still collide
    // with one of these, including a writable attachment of the same mip.
    pub fn input_buffer(&mut self, start: u64, end: u64) {
        self.buffers = true;
        self.buffer(start, end, Mode::Read);
    }

    pub fn attachment(&mut self, owner: usize, mip: u32, slices: (u32, u32), mode: Mode) {
        self.textures = true;
        self.texture(owner, (mip, 1), slices, mode);
    }

    pub fn texture(&mut self, owner: usize, mips: (u32, u32), slices: (u32, u32), mode: Mode) {
        if !self.textures {
            return;
        }
        for mip in mips.0..mips.0 + mips.1 {
            self.spans.push((
                Space::Texture(owner, mip),
                slices.0.into(),
                (slices.0 + slices.1).into(),
                mode,
            ));
        }
    }

    /// Candidate levels for a guarded read. Include every incompatible access
    /// whose slice range intersects, even one reaching only part of the array.
    pub(super) fn disjoint_reads(
        &self,
        owner: usize,
        mips: (u32, u32),
        slices: (u32, u32),
    ) -> u32 {
        let mut mask = (1u32 << mips.1) - 1;
        for &(space, lo, hi, mode) in &self.spans {
            let Space::Texture(id, mip) = space else { continue };
            if id == owner && mode != Mode::Read
                && (mips.0..mips.0 + mips.1).contains(&mip)
                && lo < u64::from(slices.0 + slices.1) && u64::from(slices.0) < hi
            {
                mask &= !(1 << (mip - mips.0));
            }
        }
        mask
    }

    /// Check all slices of every mip of a candidate against the ordinary
    /// operands. Index the incompatible spans once, even for large tables.
    pub(super) fn disjoint_texture_reads(&self) -> impl Fn(usize, (u32, u32), (u32, u32)) -> bool {
        let mut spans: Vec<_> = self
            .spans
            .iter()
            .filter_map(|&(space, lo, hi, mode)| {
                let Space::Texture(owner, mip) = space else {
                    return None;
                };
                (mode != Mode::Read).then_some((owner, mip, lo, hi))
            })
            .collect();
        spans.sort_unstable();
        move |owner, (mip, levels), (slice, count)| {
            let start = spans.partition_point(|&(id, m, _, _)| (id, m) < (owner, mip));
            spans[start..]
                .iter()
                .take_while(|&&(id, m, _, _)| id == owner && m < mip + levels)
                .all(|&(_, _, lo, hi)| hi <= u64::from(slice) || u64::from(slice + count) <= lo)
        }
    }

    pub fn finish(mut self) -> Result<(), String> {
        // Sorting avoids quadratic work on indexed arrays. Equal modes may
        // overlap. Track the entire union, including nested shorter ranges.
        self.spans
            .sort_unstable_by_key(|&(space, start, _, _)| (space, start));
        let mut previous = Space::Buffer;
        let mut end = 0;
        let mut mode = Mode::Read;
        for (space, lo, hi, next) in self.spans {
            if previous != space {
                previous = space;
                end = 0;
            }
            if lo < end && mode != next {
                match (mode, next) {
                    (Mode::Counter(_), Mode::Counter(_)) => {
                        return Err("distinct UAV slots share a counter word".into())
                    }
                    (Mode::Counter(_), _) | (_, Mode::Counter(_)) => {
                        return Err(
                            "UAV counter overlaps shader-visible data in this dispatch".into()
                        )
                    }
                    _ => {}
                }
                let location = match space {
                    Space::Buffer => format!("buffer at {lo:#x}"),
                    Space::Texture(_, mip) => format!("texture mip {mip} slice {lo}"),
                };
                return Err(format!(
                    "incompatible overlapping {location} ({mode:?}, {next:?})"
                ));
            }
            mode = next;
            end = end.max(hi);
        }
        Ok(())
    }

    /// Called last, after admitting every ordinary operand. All projected
    /// reads are mutually compatible. Exclude any that would conflict with
    /// an earlier mode, including partial overlap with a writable root tail.
    pub(super) fn disjoint_buffer_reads(&self, read: Mode) -> impl Fn(u64, u64) -> bool {
        debug_assert!(matches!(read, Mode::Read | Mode::AtomicRead));
        let mut spans: Vec<_> = self
            .spans
            .iter()
            .filter_map(|&(space, lo, hi, mode)| {
                (space == Space::Buffer && mode != read).then_some((lo, hi))
            })
            .collect();
        spans.sort_unstable();
        // Prefix maximum handles nested ranges without a quadratic scan.
        let mut end = 0;
        for (_, hi) in &mut spans {
            end = end.max(*hi);
            *hi = end;
        }
        move |lo, hi| {
            let n = spans.partition_point(|&(start, _)| start < hi);
            n == 0 || spans[n - 1].1 <= lo
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Aliases {
        Aliases {
            buffers: true,
            textures: true,
            ..Aliases::default()
        }
    }

    #[test]
    fn projected_reads_exclude_the_complete_union_of_incompatible_spans() {
        let mut a = all();
        a.buffer(8, 96, Mode::Read);
        a.buffer(20, 24, Mode::Uav);
        a.buffer(12, 64, Mode::Uav);
        a.buffer(72, 80, Mode::Uav);
        let disjoint = a.disjoint_buffer_reads(Mode::Read);
        assert!(disjoint(8, 12) && disjoint(64, 72) && disjoint(80, 96));
        assert!(!disjoint(8, 16) && !disjoint(32, 40) && !disjoint(76, 84));
    }

    #[test]
    fn projected_atomic_words_can_only_overlap_the_same_read_mode() {
        let mut a = all();
        a.buffer(8, 12, Mode::Read);
        a.buffer(12, 16, Mode::AtomicRead);
        a.buffer(16, 20, Mode::AtomicUav);
        let disjoint = a.disjoint_buffer_reads(Mode::AtomicRead);
        assert!(disjoint(12, 16));
        assert!(!disjoint(8, 16) && !disjoint(12, 20));
        assert!(!a.disjoint_buffer_reads(Mode::Read)(12, 16));
    }

    #[test]
    fn overlaps_include_nested_ranges_but_exclude_adjacent_views() {
        let mut aliases = all();
        aliases.buffer(12, 16, Mode::Uav);
        aliases.buffer(0, 64, Mode::AtomicUav);
        aliases.buffer(4, 8, Mode::AtomicUav);
        assert!(aliases.finish().is_err());
        let mut aliases = all();
        aliases.buffer(64, 68, Mode::Read);
        aliases.buffer(0, 64, Mode::AtomicUav);
        aliases.buffer(0, 48, Mode::AtomicUav);
        aliases.finish().unwrap();
    }

    #[test]
    fn ordered_aliases_require_the_same_argument_and_array_element() {
        let table = Mode::Ordered(Binding::Table { offset: 8, index: 3 });
        let mut repeated = all();
        repeated.buffer(0, 32, table);
        repeated.buffer(0, 32, table);
        repeated.finish().unwrap();
        for other in [
            Mode::Ordered(Binding::Table { offset: 8, index: 4 }),
            Mode::Ordered(Binding::Heap { index: 3 }),
            Mode::Ordered(Binding::Root { offset: 8 }),
            Mode::Read,
            Mode::Uav,
        ] {
            let mut conflict = all();
            conflict.buffer(0, 32, table);
            conflict.buffer(28, 64, other);
            assert!(conflict.finish().is_err(), "{other:?}");
        }
    }

    #[test]
    fn disjoint_mips_are_relative_and_cover_the_entire_slice_interval() {
        let mut a = all();
        let write = Mode::TextureUav(13, ShaderStage::Compute);
        // Project mips 2..6 across slices 3..6 of object 1. Either end of
        // that slice interval can disqualify an entire level.
        a.texture(1, (2, 1), (1, 2), write);
        a.texture(1, (2, 1), (6, 1), write);
        a.texture(1, (3, 1), (2, 2), write);
        a.texture(1, (4, 1), (5, 2), write);
        a.texture(1, (5, 1), (3, 3), Mode::Read);
        a.texture(2, (5, 1), (3, 3), write);
        assert_eq!(a.disjoint_reads(1, (2, 4), (3, 3)), 0b1001);
        let disjoint = a.disjoint_texture_reads();
        assert!(disjoint(1, (2, 1), (3, 3)));
        assert!(!disjoint(1, (2, 2), (3, 3)));
        assert!(!disjoint(1, (2, 1), (3, 4)));
        assert!(disjoint(1, (5, 1), (3, 3)));
        assert!(!disjoint(2, (5, 1), (3, 3)));
        assert!(disjoint(3, (2, 4), (0, 8)));
    }

    #[test]
    fn texture_views_compare_actual_subresources_and_access_paths() {
        let mut views = all();
        views.texture(1, (1, 1), (0, 2), Mode::AtomicTexture(12));
        views.texture(1, (0, 1), (0, 3), Mode::Read);
        views.texture(
            1,
            (1, 1),
            (2, 1),
            Mode::TextureUav(13, ShaderStage::Compute),
        );
        views.finish().unwrap();
        let mut views = all();
        views.texture(1, (1, 1), (0, 2), Mode::AtomicTexture(12));
        views.texture(1, (0, 2), (1, 1), Mode::Read);
        assert!(views.finish().is_err());
        for other in [
            Mode::Uav,
            Mode::TextureUav(13, ShaderStage::Compute),
            Mode::Read,
        ] {
            let mut views = all();
            views.buffer(0, 32, Mode::TextureUav(12, ShaderStage::Compute));
            views.buffer(12, 16, other);
            assert!(views.finish().is_err());
        }
    }
}
