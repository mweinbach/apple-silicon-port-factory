//! A capture has no predicate bytes until the GPU copies have completed.
//! Reconstruct the proof from the original DXIL and the exact relocations,
//! then require the captured preimage on publication, load and every replay.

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
    pub rows: HashSet<usize>,
    guard: Guard,
    resource: usize,
    byte: usize,
}

impl Pending {
    pub fn verify(&self, s: &Snapshot) -> Result<(), String> {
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

fn different_dimension(slot: Slot, b: &Binding) -> bool {
    let Binding::Table {
        descriptor: Descriptor::Texture { view, .. },
        ..
    } = b
    else {
        return false;
    };
    slot.class == Class::Srv
        && matches!(
            (slot.psv_kind, Ty(view.ty)),
            (2, Ty::Type2DArray) | (7, Ty::Type2D)
        )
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

/// A compatible snapshot stays on the ordinary path. Structured descriptors
/// carry their D3D stride in the original write, outside PSV's kind field.
pub(super) fn pending(s: &Snapshot, slots: &[Slot]) -> Result<Option<Pending>, String> {
    let pairs = || slots.iter().copied().zip(&s.bindings);
    let mismatch = pairs().any(|(slot, b)| different_dimension(slot, b));
    if !mismatch
        && !pairs().any(|(slot, b)| {
            slot.class == Class::Srv
                && slot.psv_kind == 12
                && matches!(
                    b,
                    Binding::Table {
                        descriptor: Descriptor::Buffer {
                            origin: Some(ViewDesc::Explicit(_)),
                            ..
                        },
                        ..
                    }
                )
        })
    {
        return Ok(None);
    }
    let rs = RootSignature::new_deferred(plan::signature(&s.root_signature)?);
    let access = match inactive::source(&s.dxil, &rs) {
        Ok(a) => a,
        Err(_) if !mismatch => return Ok(None), // no new exception for an unsupported reference shader
        Err(e) => return Err(format!("cannot prove inactive texture: {e}")),
    };
    let mut rows = HashSet::new();
    let mut protected = HashSet::new();
    for (i, (slot, b)) in pairs().enumerate() {
        let mut matched = access.iter().filter(|a| matches_row(slot, &rs, a));
        let a = matched.next();
        let id = if different_dimension(slot, b) {
            let Binding::Table {
                descriptor:
                    Descriptor::Texture {
                        resource,
                        view,
                        metadata,
                        origin: Some(ViewDesc::Explicit(words)),
                    },
                ..
            } = *b
            else {
                return Err("conditional texture requires its exact original SRV".into());
            };
            let component = a
                .and_then(|a| a.kind.texture_component())
                .ok_or("missing conditional texture declaration")?;
            physical_texture(s, resource, view, metadata, words, component)?;
            resource
        } else if let (
            Some(Kind::Structured { stride }),
            Binding::Table {
                descriptor:
                    Descriptor::Buffer {
                        resource,
                        offset,
                        metadata,
                        texture,
                        origin: Some(ViewDesc::Explicit(w)),
                    },
                ..
            },
        ) = (a.map(|a| a.kind), b)
        {
            if slot.class != Class::Srv || stride == w[7] {
                continue;
            }
            let start = u64::from(w[4]) | (u64::from(w[5]) << 32);
            if w[0] != 0
                || w[1] != 1
                || w[7] == 0
                || w[7] > 2048
                || w[7] % 4 != 0
                || w[8] != 0
                || start.checked_mul(u64::from(w[7])) != Some(*offset)
                || u64::from(w[6]) * u64::from(w[7]) != *metadata
                || texture.is_some()
            {
                return Err("conditional buffer disagrees with its original SRV".into());
            }
            *resource
        } else {
            continue;
        };
        if slot.count != 1 || a.is_none_or(|a| a.inactive.is_none()) || matched.next().is_some() {
            return Err(format!(
                "incompatible SRV without an inactive branch proof for {slot:?}"
            ));
        }
        protected.insert(id);
        rows.insert(i);
    }
    if rows.is_empty() {
        return Ok(None);
    }
    let guard = inactive::contract(&access)
        .map_err(|e| e.to_string())?
        .ok_or("missing inactive predicate")?;
    let cbv = access
        .iter()
        .find(|a| a.class == Class::Cbv && a.binding == guard.cbv())
        .ok_or("missing predicate CBV declaration")?;
    let Kind::ConstantBuffer { bytes } = cbv.kind else {
        return Err("invalid predicate CBV".into());
    };
    let mut sources = pairs().filter(|(slot, _)| matches_row(*slot, &rs, cbv));
    let Some((
        _,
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
    if sources.next().is_some()
        || *offset % 256 != 0
        || *metadata > 65536
        || *metadata < u64::from(bytes)
    {
        return Err("invalid predicate CBV extent or location".into());
    }
    protected.insert(*resource);
    if pairs()
        .any(|(slot, b)| slot.class == Class::Uav && protected.iter().any(|&id| writes(b, id)))
    {
        return Err(
            "conditional snapshot has a writable alias of the predicate or excluded view".into(),
        );
    }
    let byte = offset
        .checked_add(u64::from(guard.word) * 4)
        .ok_or("predicate address overflow")?;
    Ok(Some(Pending {
        rows,
        guard,
        resource: *resource as usize,
        byte: byte as usize,
    }))
}
