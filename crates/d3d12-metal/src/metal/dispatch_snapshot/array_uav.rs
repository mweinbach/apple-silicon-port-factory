//! A full array declaration can contain registers that no DXIL handle
//! selects. Retain every descriptor and image. Prove any selection gaps
//! from the original program and check the exact native translation too.
use super::*;
use crate::{
    format::{self, support2},
    metal::native::{self, array_uav as live},
};
use dxil_metal::{
    native_dxil::{indexed, Binding as Location, ResourceAccess, ResourceKind},
    DescriptorRangeType as Class, RootSignature,
};
use objc2_metal::MTLTextureType as Ty;
use std::collections::{BTreeMap, HashMap};

impl Snapshot {
    pub fn null_texture_uavs(&self) -> usize {
        self.bindings
            .iter()
            .filter(|b| {
                matches!(
                    b,
                    Binding::Table {
                        descriptor: Descriptor::NullTextureUav(_),
                        ..
                    }
                )
            })
            .count()
    }

    // Check both representations. Changing just the recorded Metal type
    // must never send the mismatched original to an ordinary library.
    fn singleton(&self, b: &Binding) -> bool {
        match b {
            Binding::Table {
                descriptor:
                    Descriptor::Texture {
                        resource,
                        view,
                        origin,
                        ..
                    },
                ..
            } => {
                Ty(view.ty) == Ty::Type2D
                    || match origin {
                        Some(ViewDesc::Explicit(w)) => w[1] == 4,
                        Some(ViewDesc::Default) => self
                            .resources
                            .get(*resource as usize)
                            .is_none_or(|r| r.desc.array_size() == 1),
                        None => false,
                    }
            }
            Binding::Table {
                descriptor: Descriptor::NullTextureUav(w),
                ..
            } => w[1] == 4,
            _ => false,
        }
    }

    fn projects(&self, slots: &[Slot]) -> bool {
        slots
            .iter()
            .zip(&self.bindings)
            .any(|(slot, b)| slot.array_uav() && self.singleton(b))
    }

    /// A restriction on replay. Admission also needs the full source proof.
    pub fn requires_array_uav_projection(&self) -> Result<bool, String> {
        if !self.bindings.iter().any(|b| self.singleton(b)) {
            return Ok(false);
        }
        Ok(self.projects(&self.slots()?))
    }

    pub(super) fn checked_array_uavs(&self, slots: &[Slot]) -> bool {
        self.null_texture_uavs() != 0 || self.projects(slots)
    }
}

// A fixed row contains no local SSA selector. Compare its entire contract
// and effective Metal access mode. Other resources can affect that mode.
type Uses<'a> = Vec<Vec<(&'a ResourceAccess, bool)>>;

fn selections<'a>(
    rs: &RootSignature,
    slots: &[Slot],
    rows: &'a [ResourceAccess],
) -> Result<Uses<'a>, String> {
    let mut registers = BTreeMap::new();
    for (i, slot) in slots.iter().enumerate().filter(|(_, s)| s.array_uav()) {
        registers.insert((slot.space, slot.register), i);
    }
    let mut uses = vec![vec![]; slots.len()];
    for a in rows.iter().filter(|a| a.class == Class::Uav) {
        let start = (a.space, a.register);
        let end = (
            a.space,
            a.register
                .saturating_add(a.count.unwrap_or(u32::MAX).saturating_sub(1)),
        );
        let Some((_, &i)) = registers.range(start..=end).next() else {
            if matches!(a.kind, ResourceKind::Texture2dArray { .. }) {
                return Err("array UAV selection outside the captured declaration".into());
            }
            continue;
        };
        let Source::Table {
            parameter,
            offset: index,
        } = slots[i].source
        else {
            return Err("array UAV needs a descriptor table".into());
        };
        let location = Location::Table {
            offset: rs.layout().parameters[parameter].offset,
            index,
        };
        if !live::fixed(a) || a.binding != location {
            return Err(format!(
                "expected a fixed array UAV selection at {location:?}"
            ));
        }
        uses[i].push((a, a.needs_texture_read_write(rows)));
    }
    Ok(uses)
}

fn canonical(w: [u32; 10]) -> Result<[u32; 6], String> {
    let raw = std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4]);
    if ViewDesc::from_d3d(true, Some(&raw)) != Some(ViewDesc::Explicit(w)) {
        return Err("noncanonical array UAV description".into());
    }
    Ok(w[..6].try_into().unwrap())
}

// Disjoint intervals per image and mip. The queue repeats the check on
// the actual retained IDs, including all other resources and placements.
type Ranges = BTreeMap<(u32, u32, u32), Span>;

struct Span {
    end: u32,
    ty: usize,
    format: u32,
    component: u32,
    coherent: bool,
    ordinary: bool,
    additional: bool,
    agreement: live::Agreement,
}

fn overlap(
    ranges: &mut Ranges,
    image: u32,
    mip: u32,
    slices: (u32, u32),
) -> Option<(u32, &mut Span)> {
    let (&(r, m, start), span) = ranges
        .range_mut(..(image, mip, slices.0 + slices.1))
        .next_back()?;
    (r == image && m == mip && span.end > slices.0).then_some((start, span))
}

fn record(
    ranges: &mut Ranges,
    image: u32,
    view: ViewKey,
    format: u32,
    component: u32,
    a: &ResourceAccess,
    rw: bool,
) -> Result<(), String> {
    let bits = format::support(format).1;
    // Source qualification only. The queue must repeat the proof for the
    // actual publication and check the execution device, even on cache hits.
    let additional = rw && live::additional(format, a);
    if ((rw || a.texel_load) && bits & support2::UAV_TYPED_LOAD == 0 && !additional)
        || (a.write && bits & support2::UAV_TYPED_STORE == 0)
    {
        return Err("unsupported array UAV typed access".into());
    }
    let (first, count) = view.slices;
    let end = first + count;
    let agreement = live::Agreement::new(a, rw);
    if let Some((start, prev)) = overlap(ranges, image, view.mips.0, view.slices) {
        if start != first
            || prev.end != end
            || prev.ty != view.ty
            || prev.format != format
            || prev.component != component
        {
            return Err("incompatible overlapping array UAV views".into());
        }
        prev.agreement.include(agreement);
        prev.coherent |= a.globally_coherent;
        prev.ordinary |= !a.globally_coherent;
        if prev.additional != additional
            || (additional || prev.coherent && prev.ordinary) && !prev.agreement.compatible()
        {
            return Err("incompatible overlapping array UAV accesses".into());
        }
    } else {
        ranges.insert(
            (image, view.mips.0, first),
            Span {
                end,
                ty: view.ty,
                format,
                component,
                coherent: a.globally_coherent,
                ordinary: !a.globally_coherent,
                additional,
                agreement,
            },
        );
    }
    Ok(())
}

pub(super) fn original(s: &Snapshot, slots: &[Slot]) -> Result<(), String> {
    let rs = RootSignature::new_deferred(plan::signature(&s.root_signature)?);
    let source = indexed::source(&s.dxil, &rs).map_err(|e| e.to_string())?;
    check(s, slots, &rs, &source, None)
}

// Called after the ordinary resource, relocation and bounds checks. An
// unused member still needs an exact view and the declaration's numeric
// type. It contributes no shader access to the overlap test.
pub(super) fn check(
    s: &Snapshot,
    slots: &[Slot],
    rs: &RootSignature,
    source: &[ResourceAccess],
    compiled: Option<&[ResourceAccess]>,
) -> Result<(), String> {
    let uses = selections(rs, slots, source)?;
    if let Some(rows) = compiled {
        if selections(rs, slots, rows)? != uses {
            return Err("native array UAV selections disagree with original DXIL".into());
        }
    }
    let mut components = HashMap::new();
    for (slot, accesses) in slots.iter().zip(&uses) {
        for (a, _) in accesses {
            let c = a.kind.texture_component().unwrap();
            if components
                .insert((slot.space, slot.first_register), c)
                .is_some_and(|old| old != c)
            {
                return Err("inconsistent array UAV declaration".into());
            }
        }
    }
    let mut ranges = Ranges::new();
    for ((slot, b), accesses) in slots.iter().zip(&s.bindings).zip(uses) {
        if !slot.array_uav() {
            continue;
        }
        let component = *components
            .get(&(slot.space, slot.first_register))
            .ok_or("no fixed access proves the array UAV declaration")?;
        let Binding::Table { descriptor, .. } = b else {
            return Err("missing array UAV descriptor".into());
        };
        match *descriptor {
            Descriptor::NullTextureUav(w) => {
                let words = canonical(w)?;
                // A gap is proved by fixed source selections, including a
                // typed use in this declaration. Replay checks the same gap
                // against the translation. Preserve the actual null write.
                let valid = if accesses.is_empty() {
                    live::unselected_null(words, component)
                } else {
                    accesses.iter().all(|(a, _)| live::null_matches(words, a))
                };
                if !valid {
                    return Err(format!(
                        "incompatible or unproved array UAV null at u{} space {}: {words:?}, component {component}, {} selections",
                        slot.register, slot.space, accesses.len()
                    ));
                }
            }
            Descriptor::Texture {
                resource,
                view,
                metadata: 0,
                origin: Some(origin),
            } => {
                let words = match origin {
                    ViewDesc::Default => None,
                    ViewDesc::Explicit(w) => Some(canonical(w)?),
                };
                let desc = s.resources[resource as usize].desc;
                let (format, expected) =
                    live::view_key(desc, words).ok_or("invalid array UAV creation description")?;
                if view != expected {
                    return Err("array UAV differs from its original D3D view".into());
                }
                native::check_component(component, format)?;
                for (a, rw) in accesses {
                    if rw
                        && live::additional(format, a)
                        && (desc.Format != format || words.is_some_and(|w| w[0] != format))
                    {
                        return Err(
                            "additional read_write array requires matching typed storage".into(),
                        );
                    }
                    record(&mut ranges, resource, view, format, component, a, rw)?;
                }
            }
            _ => {
                return Err("array UAV requires the complete original view or explicit null".into())
            }
        }
    }
    for (slot, b) in slots.iter().zip(&s.bindings) {
        if slot.array_uav() {
            continue;
        }
        if let Binding::Table {
            descriptor: Descriptor::Texture { resource, view, .. },
            ..
        } = b
        {
            for mip in view.mips.0..view.mips.0 + view.mips.1 {
                if overlap(&mut ranges, *resource, mip, view.slices).is_some() {
                    return Err("array UAV overlaps a different texture binding".into());
                }
            }
        }
    }
    Ok(())
}
