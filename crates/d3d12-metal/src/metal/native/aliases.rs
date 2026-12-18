//! Compare all stages and reachable slots of one operation. The compiler
//! cannot tell when different registers end up naming the same storage.

mod span;
pub(super) use span::Origin;

use super::{record::Check, registry::Pins};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind},
    DescriptorRangeType as Class, ShaderStage,
};
use span::Region;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    Read,
    Attachment(u8),
    // Ordinary raw/structured device words reached through a load-only UAV.
    ReadUav,
    Uav,
    // Even if two writable arguments name the same Metal view, only
    // repeated accesses through the very same argument may overlap.
    Ordered(Binding),
    // The additional compute formats are qualified for a single writable
    // argument per subresource or byte range. Two slots can hold the same ID.
    ReadWriteTexture(Binding),
    // Every use of this final ID must pass the shared table check first.
    ArrayReadWrite(u64),
    UnormStore(Binding),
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

impl Mode {
    fn compatible(self, other: Self) -> bool {
        self == other
            || matches!(
                (self, other),
                (Self::ReadUav, Self::Read | Self::Uav) | (Self::Read | Self::Uav, Self::ReadUav)
            )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Space {
    Buffer,
    Texture(usize, u32),
}

#[derive(Default)]
pub(super) struct Aliases {
    pub(super) compute_dispatch: bool,
    buffers: bool,
    textures: bool,
    skip_spans: bool,
    unorm_store: bool,
    pub(super) raw_vertex: Option<(u128, u32, u32)>,
    spans: Vec<(Region, Mode)>,
    pub(super) tables: Option<super::tables::Selection>,
    pub(super) packed_filter: super::packed_filter::Uses,
    pub(super) line_heap: Option<std::sync::Arc<super::line::Heap>>,
    pub(super) view_lod: super::view_lod::Limits,
    pub(super) shared_arrays: Option<super::array_uav::Shared>,
    // Other readers can reach the same physical slots through different
    // root parameters. They still need the final writes for those slots.
    pub(super) indexed_slots: Vec<std::ops::Range<usize>>,
    pub(super) projection: Option<super::mip::Selection>,
    pub(super) inactive: Option<super::inactive::Selection>,
}

// Build the exact predicate used by a checked directory after admitting
// ordinary operands. Equal predicates always select the same views.
#[derive(PartialEq)]
pub(super) enum Exclusions {
    Buffers(Vec<(u64, u64)>),
    Textures(Vec<(usize, u32, u64, u64)>),
}

impl Exclusions {
    pub(super) fn allows_buffer(&self, lo: u64, hi: u64) -> bool {
        let Self::Buffers(spans) = self else {
            unreachable!()
        };
        let n = spans.partition_point(|&(start, _)| start < hi);
        n == 0 || spans[n - 1].1 <= lo
    }

    // Check all slices of every mip, including partial overlaps.
    pub(super) fn allows_texture(
        &self,
        owner: usize,
        (mip, levels): (u32, u32),
        (slice, count): (u32, u32),
    ) -> bool {
        let Self::Textures(spans) = self else {
            unreachable!()
        };
        let start = spans.partition_point(|&(id, m, _, _)| (id, m) < (owner, mip));
        spans[start..]
            .iter()
            .take_while(|&&(id, m, _, _)| id == owner && m < mip + levels)
            .all(|&(_, _, lo, hi)| hi <= u64::from(slice) || u64::from(slice + count) <= lo)
    }
}

impl Aliases {
    pub(super) fn unorm_store(&mut self, binding: Binding) -> Mode {
        // A singleton can skip span collection. Still disclose the choice
        // once its whole group has passed admission.
        self.unorm_store = true;
        Mode::UnormStore(binding)
    }

    pub(super) fn disable_spans(&mut self) {
        self.buffers = false;
        self.textures = false;
        self.skip_spans = true;
    }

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
                // A proven unused image can retain a physical typed buffer.
                check_buffers |= c.axis == super::axis::Use::Unused;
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
            self.spans.push((Region::Buffer(start, end), mode));
        }
    }

    // Record fixed inputs first. A single shader access can still collide
    // with one of these, including a writable attachment of the same mip.
    pub fn input_buffer(&mut self, start: u64, end: u64) {
        if !self.skip_spans {
            self.buffers = true;
            self.buffer(start, end, Mode::Read);
        }
    }

    pub fn attachment(&mut self, owner: usize, mip: u32, slices: (u32, u32), mode: Mode) {
        if !self.skip_spans {
            self.textures = true;
            self.texture_from(owner, (mip, 1), slices, mode, Origin::Attachment);
        }
    }

    pub fn texture(&mut self, owner: usize, mips: (u32, u32), slices: (u32, u32), mode: Mode) {
        self.texture_from(owner, mips, slices, mode, Origin::Other);
    }

    pub(super) fn texture_from(
        &mut self,
        owner: usize,
        mips: (u32, u32),
        slices: (u32, u32),
        mode: Mode,
        origin: Origin,
    ) {
        if !self.textures {
            return;
        }
        for mip in mips.0..mips.0 + mips.1 {
            self.spans.push((
                Region::Texture { owner, mip, first: slices.0, end: slices.0 + slices.1, origin },
                mode,
            ));
        }
    }

    /// Keep the original read intervals until every stage has contributed.
    /// Only a single proved binding and its writable attachment may name
    /// the source. Otherwise the ordinary sweep diagnoses the original
    /// operands, independent of which descriptor was visited first.
    pub(super) fn copy_read<'a>(
        &mut self,
        group: &'a [Check],
        source: usize,
        private: usize,
    ) -> Option<&'a Check> {
        let mut target = false;
        let mut selected: Option<&Check> = None;
        for &(region, mode) in &self.spans {
            let Region::Texture { owner, origin, .. } = region else {
                continue;
            };
            if owner != source {
                continue;
            }
            match (mode, origin) {
                (Mode::Attachment(0), Origin::Attachment) if !target => target = true,
                (Mode::Read, Origin::CopyCandidate { check, .. }) => {
                    let c = group.get(check as usize)?;
                    if selected.is_some_and(|s| s.access.binding != c.access.binding) {
                        return None;
                    }
                    selected = Some(c);
                }
                _ => return None,
            }
        }
        let c = selected.filter(|_| target)?;
        for (region, _) in &mut self.spans {
            if let Region::Texture { owner, origin: Origin::CopyCandidate { .. }, .. } = region {
                if *owner == source {
                    *owner = private;
                }
            }
        }
        Some(c)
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
        for &(region, mode) in &self.spans {
            let (space, lo, hi) = region.bounds();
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

    pub(super) fn disjoint_texture_reads(&self) -> Exclusions {
        let mut spans: Vec<_> = self
            .spans
            .iter()
            .filter_map(|&(region, mode)| {
                let (space, lo, hi) = region.bounds();
                let Space::Texture(owner, mip) = space else {
                    return None;
                };
                (mode != Mode::Read).then_some((owner, mip, lo, hi))
            })
            .collect();
        spans.sort_unstable();
        Exclusions::Textures(spans)
    }

    pub(super) fn finish_group(mut self, group: &[Check], keep: &Pins) -> Result<(), String> {
        // A load-only UAV can share bytes with another ordinary UAV or
        // with a read (including an indirect argument). A writer and the
        // argument must still be disjoint. Keep the longest remaining span
        // for load-only UAVs separately. All other simultaneously live
        // spans must have the same mode, so one more span suffices.
        self.spans.sort_unstable_by(|(a, _), (b, _)| a.compare_start(b));
        let mut previous = Space::Buffer;
        let mut active: [Option<(u64, Mode, &Region)>; 2] = [None; 2];
        for &(ref region, next) in &self.spans {
            let (space, lo, hi) = region.bounds();
            let next = self.shared_arrays.as_ref().map_or(next, |a| a.mode(next));
            if previous != space {
                previous = space;
                active = [None; 2];
            }
            for &(end, mode, prior) in active.iter().flatten() {
                if lo >= end || mode.compatible(next) {
                    continue;
                }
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
                let (_, start, _) = prior.bounds();
                let location = match space {
                    Space::Buffer => format!("buffer at {lo:#x}"),
                    Space::Texture(_, mip) => format!("texture mip {mip} slice {lo}"),
                };
                return Err(format!(
                    "incompatible overlapping {location} ({mode:?} [{start:#x}, {end:#x}), {next:?} [{lo:#x}, {hi:#x})){}",
                    span::context(space, (prior.origin(), mode), (region.origin(), next), group, keep)
                ));
            }
            let span = &mut active[usize::from(next == Mode::ReadUav)];
            if span.is_none_or(|(end, _, _)| end < hi) {
                *span = Some((hi, next, region));
            }
        }
        if let Some((key, register, space)) = self.raw_vertex {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| log::warn!(target: "d3d",
                "native vertex {key:032x} t{register} space {space} declares a raw SRV but binds R16G16_SINT. If accessed, the shader reads bounded backing words without typed conversion. D3D does not guarantee this mismatch (first occurrence)"));
        }
        if self.unorm_store {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| log::warn!(target: "d3d",
                "native compute uses the bound R16G16B16A16_FLOAT UAV conversion for a write-only UNormF32 declaration, without UNORM clamping. D3D does not guarantee this type mismatch"));
        }
        Ok(())
    }

    /// Called last, after admitting every ordinary operand. All projected
    /// reads are mutually compatible. Exclude any that would conflict with
    /// an earlier mode, including partial overlap with a writable root tail.
    pub(super) fn disjoint_buffer_reads(&self, read: Mode) -> Exclusions {
        debug_assert!(matches!(read, Mode::Read | Mode::AtomicRead));
        let mut spans: Vec<_> = self
            .spans
            .iter()
            .filter_map(|&(region, mode)| {
                let (space, lo, hi) = region.bounds();
                (space == Space::Buffer && !mode.compatible(read)).then_some((lo, hi))
            })
            .collect();
        spans.sort_unstable();
        // Prefix maximum handles nested ranges without a quadratic scan.
        let mut end = 0;
        for (_, hi) in &mut spans {
            end = end.max(*hi);
            *hi = end;
        }
        Exclusions::Buffers(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Aliases {
        fn finish(self) -> Result<(), String> {
            self.finish_group(&[], &Pins::default())
        }
    }

    fn all() -> Aliases {
        Aliases {
            buffers: true,
            textures: true,
            ..Aliases::default()
        }
    }

    #[test]
    fn load_only_uav_does_not_hide_a_writer_or_an_incompatible_view() {
        let mut a = all();
        a.buffer(0, 128, Mode::ReadUav);
        a.input_buffer(80, 92);
        a.buffer(92, 96, Mode::Uav);
        let readable = a.disjoint_buffer_reads(Mode::Read);
        assert!(readable.allows_buffer(80, 92) && !readable.allows_buffer(80, 93));
        assert!(!a
            .disjoint_buffer_reads(Mode::AtomicRead)
            .allows_buffer(0, 4));
        a.finish().unwrap();

        // Exercise both sweep orders, including equal starts, short nested
        // spans and a load-only UAV that bridges two disjoint accesses.
        for (lo, hi) in [(0, 128), (20, 24), (8, 80), (32, 40)] {
            for (start, end) in [(0, 8), (8, 32), (16, 24), (24, 48), (36, 128)] {
                for flip in [false, true] {
                    let mut a = all();
                    let (first, second) = if flip {
                        (Mode::Read, Mode::Uav)
                    } else {
                        (Mode::Uav, Mode::Read)
                    };
                    a.buffer(8, 100, Mode::ReadUav);
                    a.buffer(lo, hi, first);
                    a.buffer(32, 36, Mode::ReadUav);
                    a.buffer(start, end, second);
                    assert_eq!(a.finish().is_ok(), hi <= start || end <= lo);
                }
            }
        }
        for mode in [
            Mode::AtomicRead,
            Mode::AtomicUav,
            Mode::CoherentWords,
            Mode::Counter(1),
            Mode::TextureUav(3, ShaderStage::Compute),
        ] {
            let mut a = all();
            a.buffer(0, 128, Mode::ReadUav);
            a.buffer(8, 12, Mode::Read);
            a.buffer(64, 68, mode);
            assert!(a.finish().is_err(), "{mode:?}");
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
        assert!(
            disjoint.allows_buffer(8, 12)
                && disjoint.allows_buffer(64, 72)
                && disjoint.allows_buffer(80, 96)
        );
        assert!(
            !disjoint.allows_buffer(8, 16)
                && !disjoint.allows_buffer(32, 40)
                && !disjoint.allows_buffer(76, 84)
        );
    }

    #[test]
    fn projected_atomic_words_can_only_overlap_the_same_read_mode() {
        let mut a = all();
        a.buffer(8, 12, Mode::Read);
        a.buffer(12, 16, Mode::AtomicRead);
        a.buffer(16, 20, Mode::AtomicUav);
        let disjoint = a.disjoint_buffer_reads(Mode::AtomicRead);
        assert!(disjoint.allows_buffer(12, 16));
        assert!(!disjoint.allows_buffer(8, 16) && !disjoint.allows_buffer(12, 20));
        assert!(!a.disjoint_buffer_reads(Mode::Read).allows_buffer(12, 16));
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
        assert!(disjoint.allows_texture(1, (2, 1), (3, 3)));
        assert!(!disjoint.allows_texture(1, (2, 2), (3, 3)));
        assert!(!disjoint.allows_texture(1, (2, 1), (3, 4)));
        assert!(disjoint.allows_texture(1, (5, 1), (3, 3)));
        assert!(!disjoint.allows_texture(2, (5, 1), (3, 3)));
        assert!(disjoint.allows_texture(3, (2, 4), (0, 8)));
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

    #[test]
    fn conflict_names_the_interval_still_active_after_a_nested_read() {
        let mut views = all();
        views.attachment(17, 3, (0, 7), Mode::Read);
        views.texture(17, (3, 1), (1, 2), Mode::Read);
        views.attachment(17, 3, (6, 1), Mode::Attachment(2));
        // Only the long read reaches slice 6. Mix in other owners and
        // levels to exercise sorting before resolving the conflicting pair.
        for owner in (18..64).rev() {
            views.texture(owner, (2, 2), (0, 7), Mode::Read);
        }
        let error = views.finish().unwrap_err();
        assert!(
            error.starts_with("incompatible overlapping texture mip 3 slice 6 (Read [0x0, 0x7), Attachment(2) [0x6, 0x7))"),
            "{error}"
        );
        assert!(error.contains("texture owner=0x11"), "{error}");
        assert!(error.contains("read-only depth/stencil attachment 8"), "{error}");
        assert!(!error.contains("binding unavailable"), "{error}");
    }

    #[test]
    fn buffer_intervals_keep_full_addresses_and_the_original_error() {
        let mut views = all();
        let base = 1u64 << 40;
        views.buffer(base, base + 32, Mode::Read);
        views.buffer(base + 8, base + 16, Mode::Uav);
        assert_eq!(
            views.finish().unwrap_err(),
            "incompatible overlapping buffer at 0x10000000008 (Read [0x10000000000, 0x10000000020), Uav [0x10000000008, 0x10000000010))"
        );
    }
}
