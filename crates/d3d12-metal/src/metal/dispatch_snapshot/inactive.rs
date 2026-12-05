//! Reconstruct exceptional view requirements from the original DXIL and
//! exact relocations. A projected SRV needs a private typed view on replay. An
//! inactive SRV additionally requires the captured GPU predicate bytes.

use super::*;
use crate::{
    format,
    metal::{native, views},
};
use dxil_metal::{
    native_dxil::{
        inactive::{self, Guard},
        Binding as Location, ResourceAccess, ResourceKind as Kind,
    },
    DescriptorRangeType as Class, RootSignature,
};
use objc2_metal::MTLTextureType as Ty;
use std::collections::HashSet;

pub(super) struct Pending {
    pub textures: HashSet<usize>,
    pub projects_cube: bool,
    pub projected_slices: HashSet<usize>,
    predicates: Vec<PredicateWord>,
}

struct PredicateWord {
    guard: Guard,
    resource: usize,
    byte: usize,
}

impl Pending {
    pub fn verify(&self, s: &Snapshot) -> Result<(), String> {
        self.predicates.iter().try_for_each(|p| p.verify(s))
    }
}

impl PredicateWord {
    fn verify(&self, s: &Snapshot) -> Result<(), String> {
        let r = &s.resources[self.resource];
        let word = |bytes: &[u8]| -> Result<u32, String> {
            let b = bytes
                .get(self.byte..self.byte + 4)
                .ok_or("missing captured predicate word")?;
            Ok(u32::from_le_bytes(b.try_into().unwrap()))
        };
        let before = word(&r.before)?;
        if !self.guard.accepts(before) || word(&r.after)? != before {
            return Err(format!(
                "capture cannot prove inactive SRV at CBV {:?} byte {} (preimage {before:#010x})",
                self.guard.cbv(),
                self.guard.word * 4
            ));
        }
        Ok(())
    }
}

fn table(slot: Slot, rs: &RootSignature) -> Option<Location> {
    let Source::Table { parameter, offset } = slot.source else {
        return None;
    };
    Some(Location::Table {
        offset: rs.layout().parameters.get(parameter)?.offset,
        index: offset,
    })
}

fn matches_row(slot: Slot, rs: &RootSignature, a: &ResourceAccess) -> bool {
    a.class == slot.class
        && a.space == slot.space
        && a.register == slot.register
        && table(slot, rs) == Some(a.binding)
}

// Check both representations so changing just the recorded Metal type
// to Cube cannot hide an original array SRV. Admission requires agreement.
fn cube_array(b: &Binding) -> bool {
    let Binding::Table {
        descriptor: Descriptor::Texture { view, origin, .. },
        ..
    } = b
    else {
        return false;
    };
    Ty(view.ty) == Ty::TypeCubeArray || matches!(origin, Some(ViewDesc::Explicit([_, 10, ..])))
}

impl Snapshot {
    /// A captured array at a cube binding must never be sent directly to
    /// the recorded library. This shape test only restricts replay. The
    /// full source and descriptor proof below decides admission.
    pub fn requires_cube_projection(&self) -> Result<bool, String> {
        if !self.bindings.iter().any(cube_array) {
            return Ok(false);
        }
        Ok(self
            .slots()?
            .into_iter()
            .zip(&self.bindings)
            .any(|(slot, b)| slot.psv_kind == 5 && cube_array(b)))
    }
}

fn cube(s: &Snapshot, descriptor: &Descriptor) -> Result<u32, String> {
    let Descriptor::Texture {
        resource,
        view,
        metadata: 0,
        origin: Some(ViewDesc::Explicit(w)),
    } = *descriptor
    else {
        return Err("projected cube requires its exact original array SRV".into());
    };
    let d = s
        .resources
        .get(resource as usize)
        .ok_or("missing cube image")?
        .desc;
    let raw = std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4]);
    if ViewDesc::from_d3d(false, Some(&raw)) != Some(ViewDesc::Explicit(w))
        || native::cube::single_view(d, w) != Some(view)
    {
        return Err("projected cube differs from its one-cube array SRV".into());
    }
    native::check_component(9, w[0])?;
    Ok(resource)
}

// These entries need the exact source access. A fixed null must agree
// with the declared numeric type, which PSV alone does not describe.
// Structured descriptors carry their D3D stride in the original write,
// outside PSV's kind field. Even an older relocation without that write
// can reveal a mismatch when the extent cuts through a declared element.
fn candidate<'a>(s: &Snapshot, slot: Slot, b: &'a Binding) -> Option<&'a Descriptor> {
    if slot.class != Class::Srv {
        return None;
    }
    let Binding::Table { descriptor, .. } = b else {
        return None;
    };
    match descriptor {
        Descriptor::NullFixedTextureSrv(_) => Some(descriptor),
        Descriptor::Texture { .. } if slot.psv_kind == 5 && cube_array(b) => Some(descriptor),
        Descriptor::Texture { view, .. }
            if (slot.psv_kind == 2 && Ty(view.ty) == Ty::Type2DArray)
                || (slot.psv_kind == 7 && slice::image(s, descriptor)) =>
        {
            Some(descriptor)
        }
        Descriptor::Buffer { .. } if slot.psv_kind == 12 => Some(descriptor),
        _ => None,
    }
}

fn writes(b: &Binding, id: u32) -> bool {
    match b {
        Binding::Root { resource, .. } => *resource == id,
        Binding::Table {
            descriptor: Descriptor::Texture { resource, .. },
            ..
        } => *resource == id,
        Binding::Table {
            descriptor: Descriptor::Buffer {
                resource, texture, ..
            },
            ..
        } => *resource == id || texture.is_some_and(|t| t.resource == id),
        _ => false,
    }
}

fn physical_texture(
    s: &Snapshot,
    id: u32,
    view: ViewKey,
    metadata: u64,
    words: [u32; 10],
    component: u32,
) -> Result<(), String> {
    let desc = s
        .resources
        .get(id as usize)
        .ok_or("missing conditional texture")?
        .desc;
    let (dimension, slices, plane, clamp) = match Ty(view.ty) {
        Ty::Type2D => (4, (0, 1), words[6], words[7]),
        Ty::Type2DArray => (5, (words[6], words[7]), words[8], words[9]),
        _ => return Err("unexpected conditional texture dimension".into()),
    };
    let levels = if words[5] == u32::MAX {
        desc.mip_levels().saturating_sub(words[4])
    } else {
        words[5]
    };
    let info = format::info(words[0]);
    native::check_component(component, words[0])?;
    let raw = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
    if ViewDesc::from_d3d(false, Some(&raw)) != Some(ViewDesc::Explicit(words))
        || words[1] != dimension
        || !native::valid_mapping(words[2])
        || slices != view.slices
        || (words[4], levels) != view.mips
        || plane != 0
        || clamp != 0
        || metadata != 0
        || info.is_depth_stencil()
        || info.mtl.0 != view.format
        || views::swizzle(words[2], words[0]) != view.swizzle
    {
        return Err("conditional texture disagrees with its original SRV".into());
    }
    Ok(())
}

/// Check the original write against its relocation before considering the
/// branch. Return a resource to protect only when an exception is necessary.
fn mismatch(
    s: &Snapshot,
    slot: Slot,
    d: &Descriptor,
    row: Option<&ResourceAccess>,
) -> Result<Option<u32>, String> {
    match (d, row.map(|a| a.kind)) {
        (
            &Descriptor::Texture {
                resource,
                view,
                metadata,
                origin,
                ..
            },
            kind,
        ) => {
            let Some(ViewDesc::Explicit(words)) = origin else {
                return Err("conditional texture requires its exact original SRV".into());
            };
            let component = match (slot.psv_kind, kind) {
                (2, Some(Kind::Texture2d { component }))
                | (7, Some(Kind::Texture2dArray { component })) => component,
                _ => return Err("missing or conflicting conditional texture declaration".into()),
            };
            physical_texture(s, resource, view, metadata, words, component)?;
            Ok(Some(resource))
        }
        (
            &Descriptor::Buffer {
                resource,
                offset,
                metadata,
                texture,
                origin,
            },
            Some(Kind::Structured { stride }),
        ) => {
            let Some(ViewDesc::Explicit(w)) = origin else {
                if stride == 0 || metadata % u64::from(stride) != 0 {
                    return Err(
                        "incompatible structured extent requires its exact original SRV".into(),
                    );
                }
                return Ok(None);
            };
            let differs = stride != w[7];
            if !differs && row.and_then(|a| a.inactive).is_none() {
                return Ok(None);
            }
            let start = u64::from(w[4]) | (u64::from(w[5]) << 32);
            if !matches!(w, [0, 1, 0 | 0x1688, 0, _, _, _, 1..=2048, 0, 0])
                || w[7] % 4 != 0
                || start.checked_mul(u64::from(w[7])) != Some(offset)
                || u64::from(w[6]) * u64::from(w[7]) != metadata
                || texture.is_some()
            {
                return Err("conditional buffer disagrees with its original SRV".into());
            }
            Ok(differs.then_some(resource))
        }
        _ => Ok(None),
    }
}

pub(super) fn pending(s: &Snapshot, slots: &[Slot]) -> Result<Option<Pending>, String> {
    let pairs = || slots.iter().copied().zip(&s.bindings);
    let candidates = || {
        pairs()
            .enumerate()
            .filter_map(|(i, (slot, b))| candidate(s, slot, b).map(|d| (i, slot, d)))
    };
    if candidates().next().is_none() {
        return Ok(None);
    }
    let rs = RootSignature::new_deferred(plan::signature(&s.root_signature)?);
    let access = match inactive::source(&s.dxil, &rs) {
        Ok(a) => a,
        // Original reference kernels can use features outside the native
        // verifier. Keep their old buffer ABI, with no dimension exception.
        Err(_) if candidates().all(|(_, _, d)| matches!(d, Descriptor::Buffer { .. })) => {
            return Ok(None)
        }
        Err(e) => return Err(format!("cannot verify captured texture accesses: {e}")),
    };
    let mut textures = HashSet::new();
    let mut projects_cube = false;
    let mut projected_slices = HashSet::new();
    let mut protected = HashSet::new();
    let mut required = HashSet::new();
    for (i, slot, descriptor) in candidates() {
        let mut matched = access.iter().filter(|a| matches_row(slot, &rs, a));
        if let Descriptor::NullFixedTextureSrv(words) = descriptor {
            // Check every reader before permitting even reference replay.
            // This fully captured binding needs no inactive predicate.
            let mut readers = matched.peekable();
            if readers.peek().is_none()
                || !readers.all(|a| {
                    a.count == Some(1)
                        && !a.write
                        && native::resource_heap::compatible_null_texture(words, a)
                })
            {
                return Err(format!(
                    "incompatible fixed null Texture2D SRV for {slot:?}"
                ));
            }
            continue;
        }
        let row = matched.next();
        if slot.psv_kind == 5 {
            if slot.count != 1
                || !row.is_some_and(native::cube::sampled)
                || matched.next().is_some()
            {
                return Err(format!(
                    "expected a single sampled cube binding for {slot:?}"
                ));
            }
            // The private copy is per root parameter. A second parameter
            // can retain the original array at the same heap index, but
            // the same slot within one table cannot have both shapes.
            if slots
                .iter()
                .any(|other| other.source == slot.source && other.psv_kind != 5)
            {
                return Err("another captured binding needs the original cube-array slot".into());
            }
            protected.insert(cube(s, descriptor)?);
            textures.insert(i);
            projects_cube = true;
            continue;
        }
        if let Some(a) = row.filter(|a| slot.psv_kind == 7 && a.inactive.is_none()) {
            if slot.count != 1 || matched.next().is_some() {
                return Err(format!("expected a single fixed array SRV for {slot:?}"));
            }
            protected.insert(slice::check(s, descriptor, a)?);
            textures.insert(i);
            projected_slices.insert(i);
            continue;
        }
        let Some(id) = mismatch(s, slot, descriptor, row)? else {
            continue;
        };
        let Some(guard) = row
            .and_then(|a| a.inactive)
            .filter(|_| slot.count == 1 && matched.next().is_none())
        else {
            return Err(format!(
                "incompatible SRV without an inactive branch proof for {slot:?}"
            ));
        };
        required.insert(guard);
        protected.insert(id);
        if matches!(descriptor, Descriptor::Texture { .. }) {
            textures.insert(i);
        }
    }
    if protected.is_empty() {
        return Ok(None);
    }
    // Independent parameters can see the same guest slot differently.
    // Within one parameter every reader must authorize the replacement.
    let locations: HashSet<_> = projected_slices.iter().map(|&i| slots[i].source).collect();
    if slots
        .iter()
        .enumerate()
        .any(|(i, slot)| !projected_slices.contains(&i) && locations.contains(&slot.source))
    {
        return Err("another captured binding needs the original 2D slot".into());
    }
    let mut predicates = Vec::new();
    for guard in inactive::contract(&access).map_err(|e| e.to_string())? {
        if required.remove(&guard) {
            let p = predicate_word(s, slots, &rs, &access, guard)?;
            protected.insert(p.resource as u32);
            predicates.push(p);
        }
    }
    // A projection alone has no predicate. Every requested exclusion
    // still has to consume its own matched predicate above.
    if !required.is_empty()
        || (!projects_cube && projected_slices.is_empty() && predicates.is_empty())
    {
        return Err("missing inactive predicate".into());
    }
    if pairs()
        .any(|(slot, b)| slot.class == Class::Uav && protected.iter().any(|&id| writes(b, id)))
    {
        return Err(
            "snapshot has a writable alias of the predicate, excluded view or projected SRV".into(),
        );
    }
    Ok(Some(Pending {
        textures,
        projects_cube,
        projected_slices,
        predicates,
    }))
}

fn predicate_word(
    s: &Snapshot,
    slots: &[Slot],
    rs: &RootSignature,
    access: &[ResourceAccess],
    guard: Guard,
) -> Result<PredicateWord, String> {
    let (cbv, bytes) = access
        .iter()
        .find_map(|a| guard.source_bytes(a).map(|bytes| (a, bytes)))
        .ok_or("missing predicate CBV declaration")?;
    let mut sources = slots
        .iter()
        .copied()
        .zip(&s.bindings)
        .filter(|(slot, _)| matches_row(*slot, rs, cbv));
    let Some((
        Slot {
            psv_kind: 13,
            count: 1,
            ..
        },
        Binding::Table {
            descriptor:
                Descriptor::Buffer {
                    resource,
                    offset,
                    metadata,
                    texture: None,
                    origin: None,
                },
            ..
        },
    )) = sources.next()
    else {
        return Err("missing predicate CBV relocation".into());
    };
    if sources.next().is_some() || !guard.covered_by(*offset, *metadata, bytes) {
        return Err("invalid predicate CBV extent or location".into());
    }
    let byte = offset
        .checked_add(u64::from(guard.word) * 4)
        .ok_or("predicate address overflow")?;
    Ok(PredicateWord {
        guard,
        resource: *resource as usize,
        byte: byte as usize,
    })
}
