//! Vulkan's Shader Resource Interface permits both a sampled-image variable
//! and separate image and sampler variables naming the same combined binding.
//! Naga expects two distinct globals, joined at use sites by OpSampledImage.
//! Only the internal sampler binding changes. The application still supplies
//! one Vulkan descriptor, potentially with two independently numbered slots.

use std::collections::{BTreeMap, BTreeSet};

use naga::ResourceBinding;
use spirv::StorageClass;

use super::{
    edit::{string_end, Writer},
    instructions, invalid, unsupported, Error, Op, SplitBindings, D,
};

const UNIFORM: u32 = StorageClass::UniformConstant as u32;

#[derive(Default)]
struct Descriptor {
    combined: Option<u32>,
    image: Option<u32>,
    sampler: Option<u32>,
    duplicate: bool,
}

/// Split scalar descriptors and allocate private bindings for every pair,
/// including those already normalized by extensions.
pub(in crate::spirv_metal) fn lower(
    words: &mut Vec<u32>,
    pairs: impl IntoIterator<Item = (ResourceBinding, u32)>,
) -> Result<SplitBindings, Error> {
    let mut sampled = BTreeMap::new();
    let mut images = BTreeSet::new();
    let mut sampler_ty = None;
    let mut pointers = BTreeMap::new();
    let mut sets = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut variables = Vec::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::TypeSampledImage), [_, id, image]) => {
                sampled.insert(*id, *image);
            }
            (Some(Op::TypeImage), [_, id, _, _, _, _, _, 1, _, ..]) => {
                images.insert(*id);
            }
            (Some(Op::TypeSampler), [_, id]) => sampler_ty = Some(*id),
            (Some(Op::TypePointer), [_, id, UNIFORM, base]) => {
                pointers.insert(*id, *base);
            }
            (Some(Op::Variable), [_, ty, id, UNIFORM, ..]) => variables.push((*ty, *id)),
            (Some(Op::Decorate), [_, id, kind, n]) => {
                let previous = match D::from_u32(*kind) {
                    Some(D::DescriptorSet) => sets.insert(*id, *n),
                    Some(D::Binding) => bindings.insert(*id, *n),
                    _ => None,
                };
                if previous.is_some_and(|v| v != *n) {
                    return Err(invalid(format!(
                        "conflicting descriptor decorations on %{id}"
                    )));
                }
            }
            _ => {}
        }
    }

    let mut descriptors = BTreeMap::<ResourceBinding, Descriptor>::new();
    // Reserve every source binding, including buffers and inactive globals.
    let mut used = BTreeSet::new();
    for (&id, &binding) in &bindings {
        if let Some(&group) = sets.get(&id) {
            used.insert(ResourceBinding { group, binding });
        }
    }
    for (ty, id) in variables {
        let Some(&base) = pointers.get(&ty) else {
            continue;
        };
        let (Some(&group), Some(&binding)) = (sets.get(&id), bindings.get(&id)) else {
            if sampled.contains_key(&base) {
                return Err(invalid(format!(
                    "combined image %{id} lacks set or binding"
                )));
            }
            continue;
        };
        let d = descriptors
            .entry(ResourceBinding { group, binding })
            .or_default();
        let field = if sampled.contains_key(&base) {
            &mut d.combined
        } else if images.contains(&base) {
            &mut d.image
        } else if Some(base) == sampler_ty {
            &mut d.sampler
        } else {
            continue;
        };
        d.duplicate |= field.replace(id).is_some();
    }

    let mut out = Writer::new(words);
    let mut split = SplitBindings::default();
    let mut companions = BTreeMap::new();
    let mut samplers = BTreeMap::new();
    for (src, sampler) in pairs {
        if sets.get(&sampler) != Some(&src.group)
            || bindings.get(&sampler) != Some(&src.binding)
            || samplers.insert(src, sampler).is_some()
        {
            return Err(invalid(format!("inconsistent sampler pair at {src:?}")));
        }
    }
    for (src, d) in descriptors {
        let sampler = if let Some(var) = d.combined {
            if d.image.is_some() || d.sampler.is_some() {
                return Err(unsupported(
                    "combined descriptor also has aliased image or sampler variables",
                ));
            }
            let sampler = out.id()?;
            companions.insert(var, sampler);
            sampler
        } else if let (Some(_), Some(sampler)) = (d.image, d.sampler) {
            sampler
        } else {
            continue;
        };
        if d.duplicate {
            return Err(unsupported(format!(
                "aliased combined resources at {src:?}"
            )));
        }
        if samplers.insert(src, sampler).is_some() {
            return Err(unsupported(format!("multiple sampler pairs at {src:?}")));
        }
    }
    let mut remap = BTreeMap::new();
    let mut next = BTreeMap::<u32, u32>::new();
    for (src, sampler) in samplers {
        let slot = next.entry(src.group).or_default();
        let internal = loop {
            let rb = ResourceBinding {
                group: src.group,
                binding: *slot,
            };
            if used.insert(rb) {
                break rb;
            }
            *slot = slot
                .checked_add(1)
                .ok_or_else(|| unsupported("no free sampler binding"))?;
        };
        remap.insert(sampler, internal);
        split.0.insert(src, src);
        split.0.insert(internal, src);
    }
    if remap.is_empty() {
        return Ok(split);
    }

    // Move or create the two sampler types before the first split pointer.
    let old_ptr = pointers
        .iter()
        .find_map(|(&id, &base)| (Some(base) == sampler_ty).then_some(id));
    let types = if companions.is_empty() {
        None
    } else {
        Some((
            match sampler_ty {
                Some(id) => id,
                None => out.id()?,
            },
            match old_ptr {
                Some(id) => id,
                None => out.id()?,
            },
        ))
    };
    let mut declared = false;
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::EntryPoint), [_, model, entry, rest @ ..]) if !companions.is_empty() => {
                let mut args = vec![*model, *entry];
                args.extend_from_slice(rest);
                for id in &rest[string_end(rest)?..] {
                    if let Some(sampler) = companions.get(id) {
                        args.push(*sampler);
                    }
                }
                out.push(Op::EntryPoint, &args)?;
            }
            (Some(Op::Name), [_, id, name @ ..]) if companions.contains_key(id) => {
                out.copy(w);
                let mut args = vec![companions[id]];
                args.extend_from_slice(name);
                out.push(Op::Name, &args)?;
            }
            (Some(Op::Decorate), [_, id, kind, _]) if *kind == D::Binding as u32 => {
                if let Some(rb) = remap.get(id) {
                    out.push(Op::Decorate, &[*id, *kind, rb.binding])?;
                } else {
                    out.copy(w);
                    if let Some(&sampler) = companions.get(id) {
                        let rb = remap[&sampler];
                        out.push(Op::Decorate, &[sampler, D::DescriptorSet as u32, rb.group])?;
                        out.push(Op::Decorate, &[sampler, *kind, rb.binding])?;
                    }
                }
            }
            (Some(Op::TypeSampler), [_, _]) if types.is_some() => {
                if !declared {
                    declare(&mut out, types.unwrap())?;
                    declared = true;
                }
            }
            (Some(Op::TypePointer), [_, id, UNIFORM, _])
                if types.is_some() && Some(*id) == old_ptr => {}
            (Some(Op::TypePointer), [_, id, UNIFORM, base])
                if sampled.contains_key(base) && types.is_some() =>
            {
                if !declared {
                    declare(&mut out, types.unwrap())?;
                    declared = true;
                }
                out.push(Op::TypePointer, &[*id, UNIFORM, sampled[base]])?;
            }
            (Some(Op::Variable), [_, _, id, UNIFORM, init @ ..]) if companions.contains_key(id) => {
                if !init.is_empty() {
                    return Err(unsupported("combined image initializer"));
                }
                out.copy(w);
                out.push(Op::Variable, &[types.unwrap().1, companions[id], UNIFORM])?;
            }
            (Some(Op::Load), [_, ty, id, ptr, access @ ..]) if sampled.contains_key(ty) => {
                let sampler = companions.get(ptr).ok_or_else(|| {
                    unsupported(format!("indirect or array load of combined image %{ptr}"))
                })?;
                if !access.is_empty() && access != [0] {
                    return Err(unsupported("combined image load memory access"));
                }
                let image_id = out.id()?;
                let sampler_id = out.id()?;
                out.push(Op::Load, &[sampled[ty], image_id, *ptr])?;
                out.push(Op::Load, &[types.unwrap().0, sampler_id, *sampler])?;
                out.push(Op::SampledImage, &[*ty, *id, image_id, sampler_id])?;
            }
            (Some(Op::FunctionParameter | Op::CopyObject), [_, ty, ..])
                if sampled.contains_key(ty)
                    || pointers.get(ty).is_some_and(|t| sampled.contains_key(t)) =>
            {
                return Err(unsupported("indirect combined image value"))
            }
            _ => out.copy(w),
        }
    }
    *words = out.finish();
    Ok(split)
}

fn declare(out: &mut Writer, (sampler, ptr): (u32, u32)) -> Result<(), Error> {
    out.push(Op::TypeSampler, &[sampler])?;
    out.push(Op::TypePointer, &[ptr, UNIFORM, sampler])
}
