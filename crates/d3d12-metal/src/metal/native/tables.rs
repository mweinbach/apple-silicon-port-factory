//! A shader can require a different Metal texture type, format or relative
//! mip minimum at one table slot.
//! Reserve private root storage at recording. Only submission knows which
//! volatile slots need a sibling view. Never rewrite a guest descriptor.
use super::{
    array_uav, cube, r32,
    record::{Check, Source},
    registry::{Generation, Pins, Registry},
    slice,
    storage::{Page, Pages, Region},
    Group, GroupKind,
};
use dxil_metal::{native_dxil::Binding, runtime::DescriptorTableEntry as Slot};
use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{Arc, Once},
};

mod half;
pub(super) use half::shared_filter;

// The CPU templates are immutable after recording. Keep offsets into one
// list-local vector so each draw needs neither a box nor a Metal allocation.
#[derive(Default)]
pub(in crate::metal) struct Roots {
    pub(super) pages: Pages,
    originals: Vec<u8>,
}

pub(in crate::metal) struct Arguments {
    pub(super) copy: Option<Arc<super::draw_copy::Copy>>,
    buffer: Region,
    bound: Range<usize>,
    // An indexed draw binds a tagged template. Participating stages then
    // fetch ordinary descriptors from a second, untagged image at this
    // GPU stride. Its equal-sized CPU copy follows bound without padding.
    ordinary: Option<usize>,
}

impl Roots {
    pub(super) fn record(&mut self, group: &mut Group, image: &[u8]) -> Result<u64, String> {
        let buffer = self.pages.reserve(image.len())?;
        let address = buffer.address();
        group.tables = Some(self.capture(buffer, image, None));
        Ok(address)
    }

    pub(super) fn capture(
        &mut self,
        buffer: Region,
        bound: &[u8],
        ordinary: Option<(usize, &[u8])>,
    ) -> Arguments {
        let start = self.originals.len();
        self.originals.extend_from_slice(bound);
        let end = self.originals.len();
        Arguments {
            copy: None,
            buffer,
            bound: start..end,
            ordinary: ordinary.map(|(stride, image)| {
                debug_assert_eq!(image.len(), bound.len());
                self.originals.extend_from_slice(image);
                stride
            }),
        }
    }

    pub(in crate::metal) fn discard(&mut self, group: &Group) {
        if let Some(args) = &group.tables {
            self.originals.truncate(args.bound.start);
        }
    }
}

pub(super) fn record_dispatch(
    roots: &mut Roots,
    group: &mut Group,
    checks: &[Check],
    root: u64,
    image: Option<&[u8]>,
) -> Result<u64, String> {
    let direct = group.kind == GroupKind::Compute;
    if !checks.iter().any(|c| {
        cube::projection(c).is_some()
            || slice::projection(c).is_some()
            || shared_filter(c)
            || direct && (array_uav::eligible(c) || c.axis == super::axis::Use::Unused)
    }) {
        return Ok(root);
    }
    if root == 0 || (!direct && group.kind != GroupKind::IndirectCompute) || group.tables.is_some()
    {
        return Err("invalid private dispatch arguments".into());
    }
    // The final heap contents can change after Close. Reserve a private
    // address now, without inspecting a single volatile descriptor.
    roots.record(group, image.ok_or("missing native dispatch root image")?)
}

// A queue needs the backing pages until completion. The immutable templates
// belong to the recording. Scratch patch coordinates are local to one group.
#[derive(Default)]
pub(super) struct Published {
    roots: Vec<Arc<Page>>,
    copies: Vec<Arc<Page>>,
    pages: Pages,
    patches: Vec<(usize, u64)>,
}

impl Published {
    pub(super) fn reserve(&mut self, count: usize) -> Result<Region, String> {
        let bytes = count
            .checked_mul(size_of::<Slot>())
            .ok_or("private table size overflow")?;
        let copy = self.pages.reserve(bytes)?;
        copy.pin(&mut self.copies);
        Ok(copy)
    }
}

// A single table can need different interpretations at different slots.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Projection {
    Cube,
    CubeArray,
    Image,
    Array,
    ArrayUav,
    Float(Generation),
    DrawCopy,
}

impl Projection {
    fn accepts(self, c: &Check) -> bool {
        match self {
            Self::Cube | Self::CubeArray => cube::projection(c) == Some(self),
            Self::Image | Self::Array => slice::projection(c) == Some(self),
            Self::ArrayUav => array_uav::eligible(c),
            Self::Float(_) => c.r32 == Some(r32::Access::Sample),
            Self::DrawCopy => super::draw_copy::sample(c),
        }
    }

    fn warn(self) {
        match self {
            Self::DrawCopy => {}, // Warn only after admitting the entire batch.
            Self::Cube => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native shader uses an exact six-face Metal cube for a one-cube array SRV. D3D does not guarantee this dimension mismatch"));
            }
            Self::CubeArray => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native shader samples a cube SRV as a one-cube Metal array. D3D does not guarantee this dimension mismatch"));
            }
            Self::Image => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native shader reads the selected array slice as a Metal 2D image. D3D does not guarantee this dimension mismatch"));
            }
            Self::Array => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native shader reads a 2D SRV as a one-layer Metal array. D3D does not guarantee this dimension mismatch"));
            }
            Self::ArrayUav => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native compute uses a 2D UAV as a one-layer Metal array. D3D does not guarantee this dimension mismatch"));
            }
            Self::Float(_) => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native draw samples R32_UINT words as R32_FLOAT while preserving unsigned loads. D3D does not guarantee this numeric mismatch"));
            }
        }
    }
}

// A selected slice can need both a sibling texture and a view-relative
// minimum. Keep the two proofs independent, even at the same slot.
#[derive(Default)]
struct Replacement {
    excluded: bool,
    view: Option<(Projection, u64)>,
    minimum: Option<f32>,
    // Match the complete shared publication before substituting private
    // filter words. Sibling view and relative minimum edits follow this.
    filter: Option<(Slot, Slot)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexedSource {
    Pages,
    Table,
}

// Root byte offset -> relative slot -> exact replacement. Different
// parameters may legitimately need different views of the same heap slot.
#[derive(Default)]
pub(super) struct Selection {
    pub(super) copy: Option<Arc<super::draw_copy::Copy>>,
    direct_compute: bool,
    pub(super) sample_pair: Option<super::SamplePair>,
    pub(super) legacy_minimum: Option<u32>,
    slots: BTreeMap<u32, BTreeMap<u32, Replacement>>,
    // A checked directory either has private pages or admits the whole
    // range through the ordinary root. Record the actual result for every
    // linked row, including shorter suffixes and other stages.
    indexed: BTreeMap<(u128, dxil_metal::ShaderStage, usize), IndexedSource>,
    excluded_zeros: std::collections::BTreeSet<usize>,
    pub(super) uint_loads: Vec<Generation>,
}

impl Selection {
    pub(super) fn new(kind: GroupKind) -> Self {
        Self {
            direct_compute: kind == GroupKind::Compute,
            sample_pair: match kind {
                GroupKind::Graphics { view_lod, .. } => view_lod,
                _ => None,
            },
            ..Self::default()
        }
    }

    // Reserving an indirect SRV template must not opt unrelated UAVs
    // into the direct dispatch interpretation or its explicit null rules.
    pub(super) fn array_uav(&self, c: &Check) -> bool {
        self.direct_compute && array_uav::eligible(c)
    }

    pub(super) fn record_directory(&mut self, c: &Check, sparse: bool) -> Result<(), String> {
        let source = if sparse {
            IndexedSource::Pages
        } else {
            IndexedSource::Table
        };
        if self
            .indexed
            .insert((c.key, c.stage, c.row), source)
            .is_some_and(|old| old != source)
        {
            return Err("conflicting indexed table admissions".into());
        }
        Ok(())
    }

    // The tile proof needs the original table. Even a replacement at a
    // different index publishes a private copy of this root parameter.
    pub(super) fn projects(&self, binding: Binding) -> bool {
        matches!(binding, Binding::Table { offset, .. } if self.slots.contains_key(&offset))
    }

    // A second distinct input of the attachment must keep its original
    // span. The ordinary overlap check then rejects the entire draw, in
    // either traversal order. Duplicate reads of one slot share its view.
    pub(super) fn single_copy_binding(&self, binding: Binding) -> bool {
        self.slots.iter().all(|(&offset, slots)| {
            slots.iter().all(|(&index, r)| {
                !matches!(r.view, Some((Projection::DrawCopy, _)))
                    || binding == Binding::Table { offset, index }
            })
        })
    }

    fn replacement(&mut self, binding: Binding) -> Result<&mut Replacement, String> {
        let Binding::Table { offset, index } = binding else {
            return Err("a projected view needs a root table".into());
        };
        Ok(self
            .slots
            .entry(offset)
            .or_default()
            .entry(index)
            .or_default())
    }

    pub(super) fn exclude(&mut self, binding: Binding, zero: Option<usize>) -> Result<(), String> {
        if !self.direct_compute {
            return Err("excluding a slot requires a direct compute dispatch".into());
        }
        self.replacement(binding)?.excluded = true;
        if let Some(address) = zero {
            self.excluded_zeros.insert(address);
        }
        Ok(())
    }

    pub(super) fn relative_minimum(
        &mut self,
        binding: Binding,
        minimum: f32,
    ) -> Result<(), String> {
        if self
            .replacement(binding)?
            .minimum
            .replace(minimum)
            .is_some_and(|old| old != minimum)
        {
            return Err("conflicting resource minima at one table slot".into());
        }
        Ok(())
    }

    pub(super) fn insert(
        &mut self,
        binding: Binding,
        projection: Projection,
        id: u64,
    ) -> Result<(), String> {
        if self
            .replacement(binding)?
            .view
            .replace((projection, id))
            .is_some_and(|old| old != (projection, id))
        {
            return Err("conflicting projected views at one table slot".into());
        }
        Ok(())
    }

    pub(super) fn publish(
        self,
        args: &Arguments,
        roots: &Roots,
        checks: &[Check],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        keep.tables.patches.clear();
        live.check_excluded_zeros(&self.excluded_zeros, checks, keep)?;
        if let Some(minimum) = self.legacy_minimum {
            if self
                .slots
                .values()
                .any(|s| s.values().any(|r| r.filter.is_some()))
            {
                return Err("legacy sampler minimum conflicts with private filter words".into());
            }
            let pair = self
                .sample_pair
                .ok_or("missing ResourceMinLODClamp proof")?;
            let patch = pair.publish(minimum, checks, live, keep)?;
            keep.tables.patches.push(patch);
        }
        // A prior compute or fragment warning must not hide a vertex
        // mismatch. Report only readers of an actually published sibling.
        let mut vertex_array = None;
        let mut other_array = false;
        for (&offset, slots) in &self.slots {
            // Check after *all* ordinary rows. The load can come before
            // or after the sample and must name the very same managed write.
            for (projection, _) in slots.values().filter_map(|s| s.view) {
                if let Projection::Float(generation) = projection {
                    if !self.uint_loads.contains(&generation) {
                        return Err("R32_UINT float sampling requires a separate fixed unsigned load of the same tracked view".into());
                    }
                }
            }
            // Only an actual page directory lets us omit a range. Dense
            // readers follow this root even when their index is guarded.
            // They were admitted slot by slot, just like ordinary readers.
            let indexed = |c: &Check| self.indexed.get(&(c.key, c.stage, c.row)).copied();
            let rows = checks.iter().filter(|c| {
                matches!(c.access.binding, Binding::Table { offset: o, .. } | Binding::StaticSampler { offset: o, .. } if o == offset)
                    && !(c.access.guarded_index() && indexed(c) == Some(IndexedSource::Pages))
            });
            let mut count = 0;
            for c in rows.clone() {
                if c.access.guarded_index() && indexed(c) != Some(IndexedSource::Table) {
                    return Err("missing indexed admission for projected table".into());
                }
                let span = c
                    .access
                    .descriptor_range(u32::MAX)
                    .map_err(|e| e.to_string())?;
                for (_, replacement) in slots.range(span.clone()) {
                    if replacement.excluded
                        && (c.axis != super::axis::Use::Unused
                            || replacement.view.is_some()
                            || replacement.minimum.is_some()
                            || replacement.filter.is_some())
                    {
                        return Err("another access needs the excluded table entry".into());
                    }
                    if replacement.minimum.is_some() && c.access.heap_lod_samplers.is_empty() {
                        return Err(
                            "another shader access needs the original resource minimum".into()
                        );
                    }
                    let Some((projection, _)) = replacement.view else {
                        continue;
                    };
                    if !projection.accepts(c) {
                        return Err(match projection {
                            Projection::Cube => {
                                "another shader access requires the original cube-array slot"
                            }
                            Projection::CubeArray => {
                                "another shader access requires the original cube slot"
                            }
                            Projection::Image => {
                                "another shader access requires the original 2D array slot"
                            }
                            Projection::Array | Projection::ArrayUav => {
                                "another shader access requires the original 2D slot"
                            }
                            Projection::DrawCopy => "another access requires the original color image",
                            Projection::Float(_) => {
                                "another shader access requires the original R32_UINT slot"
                            }
                        }
                        .into());
                    }
                    if projection == Projection::Array {
                        if c.stage == dxil_metal::ShaderStage::Vertex {
                            vertex_array.get_or_insert(c);
                        } else {
                            other_array = true;
                        }
                    }
                }
                // An ordered argument can require storage past a narrowed selection.
                count = count.max(span.end).max(c.required_slots);
            }
            let copy = keep.tables.reserve(count as usize)?;
            let dst = copy
                .ptr(0, count as usize * size_of::<Slot>())?
                .cast::<Slot>();
            // Still under the registry read lock. Never read holes between
            // admitted ranges. They can be changing even during submission.
            for c in rows {
                if let (Source::Static(saved), Binding::StaticSampler { index, .. }) =
                    (&c.source, c.access.binding)
                {
                    let slot = self.filter_slot(c.access.binding, saved.entry)?;
                    // The checked singleton was included in count above.
                    unsafe { dst.add(index as usize).write(slot) };
                    continue;
                }
                let Source::Table { heap, table } = c.source else {
                    return Err("missing original descriptor table".into());
                };
                for (i, _, slot) in live.slots(heap, table, &c.access, c.required_slots, keep)? {
                    if i >= count {
                        return Err("projected slot outside the admitted ranges".into());
                    }
                    let mut slot = self.filter_slot(Binding::Table { offset, index: i }, slot)?;
                    if let Some(replacement) = slots.get(&i) {
                        // Each reservation is a fresh range of a zero-initialized
                        // Metal buffer. Leave a gap so even a speculative fetch
                        // cannot see the incompatible ID. Keep the guest write.
                        if replacement.excluded {
                            continue;
                        }
                        if let Some((_, id)) = replacement.view {
                            slot.texture_view_id = id;
                        }
                        if let Some(minimum) = replacement.minimum {
                            let low = u64::from(minimum.to_bits());
                            slot.metadata = (slot.metadata & !u64::from(u32::MAX)) | low;
                        }
                    }
                    // Fresh exclusive range with room for count slots.
                    unsafe { dst.add(i as usize).write(slot) };
                }
            }
            keep.tables.patches.push((offset as usize, copy.address()));
        }
        // The exclusive submission claim protects both images. Restore
        // even when a retry no longer needs a projection. A previous batch
        // could have failed after publication and released its tables.
        let bound = &roots.originals[args.bound.clone()];
        let ordinary = args.ordinary.map(|stride| {
            (
                stride,
                &roots.originals[args.bound.end..args.bound.end + bound.len()],
            )
        });
        let restore = |start: usize, original: &[u8]| -> Result<(), String> {
            let dst = args.buffer.ptr(start, original.len())?;
            // The CPU template lives in a separate vector. Initialize this
            // exclusive range before borrowing its bytes for patching.
            let image = unsafe {
                dst.copy_from_nonoverlapping(original.as_ptr(), original.len());
                std::slice::from_raw_parts_mut(dst, original.len())
            };
            for (at, address) in &keep.tables.patches {
                let word = image
                    .get_mut(*at..*at + 8)
                    .ok_or("projected table outside root image")?;
                // Only directory tags differ between the two templates.
                // Keep the tag in the bound image. The shader follows it
                // to the ordinary image, where it gets the private table.
                if start == 0
                    && ordinary.is_some_and(|(_, bytes)| bytes.get(*at..*at + 8) != Some(&*word))
                {
                    continue;
                }
                word.copy_from_slice(&address.to_le_bytes());
            }
            Ok(())
        };
        restore(0, bound)?;
        if let Some((stride, original)) = ordinary {
            restore(stride, original)?;
        }
        if let Some(c) = vertex_array {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| log::warn!(target: "d3d",
                "native vertex shader {:032x} uses a 2D SRV at t{} space {} as a one-layer Metal array if read. D3D does not guarantee this dimension mismatch",
                c.key, c.access.register, c.access.space));
        }
        for (projection, _) in self
            .slots
            .values()
            .flat_map(|slots| slots.values())
            .filter_map(|s| s.view)
        {
            if projection != Projection::Array || other_array {
                projection.warn();
            }
        }
        args.buffer.pin(&mut keep.tables.roots);
        Ok(())
    }
}
