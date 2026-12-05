//! A shader can require a different Metal texture type, format or relative
//! mip minimum at one table slot.
//! Reserve private root storage at recording. Only submission knows which
//! volatile slots need a sibling view. Never rewrite a guest descriptor.
use super::{
    array_uav, cube,
    guarded::Shared,
    r32,
    record::{Check, Source},
    registry::{Generation, Pins, Registry},
    slice, Group, GroupKind,
};
use dxil_metal::{native_dxil::Binding, runtime::DescriptorTableEntry as Slot};
use objc2_metal::MTLBuffer;
use std::{
    collections::BTreeMap,
    sync::{Arc, Once},
};

pub(in crate::metal) struct Arguments {
    buffer: Arc<Shared>,
    bound: Box<[u8]>,
    // An indexed draw binds a tagged template. Participating stages then
    // fetch ordinary descriptors from a second, untagged image. Preserve
    // both, including every tag and all indirect patch destinations.
    ordinary: Option<(usize, Box<[u8]>)>,
}

impl Arguments {
    pub(super) fn new(image: &[u8]) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            buffer: Arc::new(Shared::new(image.len())?),
            bound: image.into(),
            ordinary: None,
        }))
    }

    pub(super) fn indexed(
        buffer: Arc<Shared>,
        bound: &[u8],
        stride: usize,
        original: &[u8],
    ) -> Arc<Self> {
        Arc::new(Self {
            buffer,
            bound: bound.into(),
            ordinary: Some((stride, original.into())),
        })
    }

    pub(super) fn address(&self) -> u64 {
        self.buffer.0.gpuAddress()
    }
}

pub(super) fn record_dispatch(
    group: &mut Group,
    checks: &[Check],
    root: u64,
    image: Option<&[u8]>,
) -> Result<u64, String> {
    let direct = group.kind == GroupKind::Compute;
    if !checks.iter().any(|c| {
        cube::projection(c).is_some()
            || slice::projection(c).is_some()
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
    let args = Arguments::new(image.ok_or("missing native dispatch root image")?)?;
    let address = args.address();
    group.tables = Some(args);
    Ok(address)
}

pub(super) struct Published {
    _args: Arc<Arguments>,
    _tables: Vec<(usize, Shared)>,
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
}

impl Projection {
    fn accepts(self, c: &Check) -> bool {
        match self {
            Self::Cube | Self::CubeArray => cube::projection(c) == Some(self),
            Self::Image | Self::Array => slice::projection(c) == Some(self),
            Self::ArrayUav => array_uav::eligible(c),
            Self::Float(_) => c.r32 == Some(r32::Access::Sample),
        }
    }

    fn warn(self) {
        match self {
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
    minimum: Option<u32>,
}

// Root byte offset -> relative slot -> exact replacement. Different
// parameters may legitimately need different views of the same heap slot.
#[derive(Default)]
pub(super) struct Selection {
    direct_compute: bool,
    pub(super) sample_pair: Option<super::SamplePair>,
    pub(super) legacy_minimum: Option<u32>,
    slots: BTreeMap<u32, BTreeMap<u32, Replacement>>,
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

    pub(super) fn projects(&self, binding: Binding) -> bool {
        matches!(binding, Binding::Table { offset, .. } if self.slots.contains_key(&offset))
    }

    fn replacement(&mut self, binding: Binding) -> Result<&mut Replacement, String> {
        let Binding::Table { offset, index } = binding else {
            return Err("a projected view needs a root table".into());
        };
        Ok(self.slots.entry(offset).or_default().entry(index).or_default())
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

    pub(super) fn relative_minimum(&mut self, binding: Binding, minimum: u32) -> Result<(), String> {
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
        args: &Arc<Arguments>,
        checks: &[Check],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let mut tables = Vec::new();
        live.check_excluded_zeros(&self.excluded_zeros, checks, keep)?;
        if let Some(minimum) = self.legacy_minimum {
            let pair = self
                .sample_pair
                .ok_or("missing ResourceMinLODClamp proof")?;
            tables.push(pair.publish(minimum, checks, live, keep)?);
        }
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
            // Indexed draw publication proved a separate live directory
            // for every guarded range sharing this parameter. Never copy
            // those sparse ranges, including unwritten slots.
            let rows = checks.iter().filter(|c| {
                matches!(c.access.binding, Binding::Table { offset: o, .. } if o == offset)
                    && !(args.ordinary.is_some() && c.access.indexed_draw.is_some())
            });
            let mut count = 0;
            for c in rows.clone() {
                if c.access.guarded_index() {
                    return Err("cannot copy a guarded indexed range into a projected table".into());
                }
                let span = c
                    .access
                    .descriptor_range(u32::MAX)
                    .map_err(|e| e.to_string())?;
                for (_, replacement) in slots.range(span.clone()) {
                    if replacement.excluded
                        && (c.axis != super::axis::Use::Unused
                            || replacement.view.is_some()
                            || replacement.minimum.is_some())
                    {
                        return Err("another access needs the excluded table entry".into());
                    }
                    if replacement.minimum.is_some() && c.access.heap_lod_samplers.is_empty() {
                        return Err("another shader access needs the original resource minimum".into());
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
                            Projection::Float(_) => {
                                "another shader access requires the original R32_UINT slot"
                            }
                        }
                        .into());
                    }
                }
                // An ordered argument can require storage past a narrowed selection.
                count = count.max(span.end).max(c.required_slots);
            }
            let copy = Shared::new(count as usize * size_of::<Slot>())?;
            let dst = copy.0.contents().as_ptr().cast::<Slot>();
            // Still under the registry read lock. Never read holes between
            // admitted ranges. They can be changing even during submission.
            for c in rows {
                let Source::Table { heap, table } = c.source else {
                    return Err("missing original descriptor table".into());
                };
                for (i, _, mut slot) in
                    live.slots(heap, table, &c.access, c.required_slots, keep)?
                {
                    if let Some(replacement) = slots.get(&i) {
                        // No invocation consumes this entry. Keep a speculative
                        // descriptor fetch inside the private table, away from
                        // the incompatible object. Never change the guest write.
                        if replacement.excluded {
                            slot = Slot::NULL;
                        }
                        if let Some((_, id)) = replacement.view {
                            slot.texture_view_id = id;
                        }
                        if let Some(minimum) = replacement.minimum {
                            let low = u64::from((minimum as f32).to_bits());
                            slot.metadata = (slot.metadata & !u64::from(u32::MAX)) | low;
                        }
                    }
                    if i >= count {
                        return Err("projected slot outside the admitted ranges".into());
                    }
                    // Fresh exclusive shared allocation with room for count slots.
                    unsafe { dst.add(i as usize).write(slot) };
                }
            }
            tables.push((offset as usize, copy));
        }
        // The exclusive submission claim protects both images. Restore
        // even when a retry no longer needs a projection. A previous batch
        // could have failed after publication and released its tables.
        let restore = |start: usize, original: &[u8]| -> Result<(), String> {
            let b = &args.buffer.0;
            if start + original.len() > b.length() {
                return Err("private root outside allocation".into());
            }
            let image = unsafe {
                std::slice::from_raw_parts_mut(
                    b.contents().as_ptr().cast::<u8>().add(start),
                    original.len(),
                )
            };
            image.copy_from_slice(original);
            for (at, copy) in &tables {
                let word = image
                    .get_mut(*at..*at + 8)
                    .ok_or("projected table outside root image")?;
                // Only directory tags differ between the two templates.
                // Keep the tag in the bound image. The shader follows it
                // to the ordinary image, where it gets the private table.
                if start == 0
                    && args
                        .ordinary
                        .as_ref()
                        .is_some_and(|(_, bytes)| bytes.get(*at..*at + 8) != Some(&*word))
                {
                    continue;
                }
                word.copy_from_slice(&copy.0.gpuAddress().to_le_bytes());
            }
            Ok(())
        };
        restore(0, &args.bound)?;
        if let Some((stride, original)) = &args.ordinary {
            restore(*stride, original)?;
        }
        for (projection, _) in self
            .slots
            .values()
            .flat_map(|slots| slots.values())
            .filter_map(|s| s.view)
        {
            projection.warn();
        }
        keep.tables.push(Published {
            _args: args.clone(),
            _tables: tables,
        });
        Ok(())
    }
}
