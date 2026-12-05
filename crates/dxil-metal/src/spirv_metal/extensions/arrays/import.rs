//! Normalize descriptor declarations before the scalar combined-sampler pass.
//! SPIR-V IDs identify every rewritten access. Names and source languages do
//! not participate in the lowering.

use std::collections::{BTreeMap, BTreeSet};

use naga::{ResourceBinding, StorageAccess};
use spirv::{Capability as C, Decoration as D, Op, StorageClass as S};

use super::{invalid, unsupported, Arrays, Error, Kind};
use crate::spirv_metal::spv::{
    edit::{string_end, Writer},
    instructions,
};

pub(super) mod images;
mod packed;
mod values;

const HANDLE: u32 = S::UniformConstant as u32;

#[derive(Default)]
struct Declarations {
    sets: BTreeMap<u32, u32>,
    bindings: BTreeMap<u32, u32>,
    blocks: BTreeMap<u32, bool>,
    pointers: BTreeMap<u32, (u32, u32)>,
    arrays: BTreeMap<u32, (u32, Option<u32>)>,
    images: BTreeSet<u32>,
    storage_images: BTreeMap<u32, u32>,
    sampled: BTreeMap<u32, u32>,
    sampler: Option<u32>,
    access: BTreeMap<u32, StorageAccess>,
    member_count: BTreeMap<u32, usize>,
    member_limits: BTreeMap<(u32, u32), StorageAccess>,
    variables: Vec<(u32, u32, u32)>,
    non_uniform: Vec<u32>,
    caps: BTreeSet<u32>,
}

impl Declarations {
    fn collect(words: &[u32]) -> Self {
        let mut d = Self::default();
        for (_, op, w) in instructions(words) {
            match (op, w) {
                (Some(Op::Capability), [_, cap]) => {
                    d.caps.insert(*cap);
                }
                (Some(Op::Decorate), [_, id, kind, n]) => match D::from_u32(*kind) {
                    Some(D::DescriptorSet) => {
                        d.sets.insert(*id, *n);
                    }
                    Some(D::Binding) => {
                        d.bindings.insert(*id, *n);
                    }
                    _ => {}
                },
                (Some(Op::Decorate), [_, id, kind]) => match D::from_u32(*kind) {
                    Some(D::Block | D::BufferBlock) => {
                        d.blocks.insert(*id, *kind == D::BufferBlock as u32);
                    }
                    Some(D::NonUniform) => d.non_uniform.push(*id),
                    Some(D::NonReadable | D::NonWritable) => {
                        let denied = if *kind == D::NonReadable as u32 {
                            StorageAccess::LOAD
                        } else {
                            StorageAccess::STORE
                        };
                        d.access
                            .entry(*id)
                            .or_insert(StorageAccess::LOAD | StorageAccess::STORE)
                            .remove(denied);
                    }
                    _ => {}
                },
                (Some(Op::TypePointer), [_, id, class, base]) => {
                    d.pointers.insert(*id, (*class, *base));
                }
                (Some(Op::TypeStruct), [_, id, members @ ..]) => {
                    d.member_count.insert(*id, members.len());
                }
                (Some(Op::MemberDecorate), [_, id, i, dec])
                    if matches!(D::from_u32(*dec), Some(D::NonReadable | D::NonWritable)) =>
                {
                    let denied = if *dec == D::NonReadable as u32 {
                        StorageAccess::LOAD
                    } else {
                        StorageAccess::STORE
                    };
                    d.member_limits.entry((*id, *i)).or_default().insert(denied);
                }
                (Some(Op::TypeArray), [_, id, base, len]) => {
                    d.arrays.insert(*id, (*base, Some(*len)));
                }
                (Some(Op::TypeRuntimeArray), [_, id, base]) => {
                    d.arrays.insert(*id, (*base, None));
                }
                (Some(Op::TypeImage), [_, id, _, _, _, _, _, sampled, format, ..]) => {
                    d.images.insert(*id);
                    if *sampled == 2 {
                        d.storage_images.insert(*id, *format);
                    }
                }
                (Some(Op::TypeSampledImage), [_, id, image]) => {
                    d.sampled.insert(*id, *image);
                }
                (Some(Op::TypeSampler), [_, id]) => d.sampler = Some(*id),
                (Some(Op::Variable), [_, ptr, id, class, ..])
                    if matches!(
                        S::from_u32(*class),
                        Some(S::UniformConstant | S::Uniform | S::StorageBuffer)
                    ) =>
                {
                    d.variables.push((*ptr, *id, *class))
                }
                _ => {}
            }
        }
        d
    }
}

pub(super) fn lower(words: &mut Vec<u32>) -> Result<Option<Arrays>, Error> {
    if !instructions(words)
        .any(|(_, op, _)| matches!(op, Some(Op::TypeArray | Op::TypeRuntimeArray)))
    {
        return Ok(None);
    }
    let d = Declarations::collect(words);
    let mut out = Writer::new(words);
    let mut source = BTreeMap::<ResourceBinding, Vec<(Kind, bool)>>::new();
    let mut active_types = BTreeSet::new();
    let mut block_ptrs = BTreeSet::new();
    let mut image_roots = BTreeSet::new();
    let mut companions = BTreeMap::new();
    let mut samplers = BTreeMap::new();
    for &(ptr, id, class) in &d.variables {
        let Some(&(space, array)) = d.pointers.get(&ptr) else {
            continue;
        };
        let Some(&(base, length)) = d.arrays.get(&array) else {
            continue;
        };
        if space != class {
            return Err(invalid("pointer storage class mismatch"));
        }
        let rb = ResourceBinding {
            group: *d
                .sets
                .get(&id)
                .ok_or_else(|| invalid(format!("missing DescriptorSet on %{id}")))?,
            binding: *d
                .bindings
                .get(&id)
                .ok_or_else(|| invalid(format!("missing Binding on %{id}")))?,
        };
        // The shared specialization pass resolves the original length ID
        // after extensions run, including on both halves of a split array.
        let runtime = length.is_none();
        if runtime && !d.caps.contains(&(C::RuntimeDescriptorArray as u32)) {
            return Err(invalid("missing RuntimeDescriptorArray capability"));
        }
        active_types.insert(array);
        let kinds = source.entry(rb).or_default();
        if class == HANDLE {
            if d.sampled.contains_key(&base) {
                image_roots.insert(id);
                let sampler = out.id()?;
                companions.insert(id, sampler);
                samplers.insert(rb, sampler);
                kinds.extend([(Kind::Image, runtime), (Kind::Sampler, runtime)]);
            } else if let Some(&format) = d.storage_images.get(&base) {
                if format == spirv::ImageFormat::Unknown as u32 {
                    return Err(unsupported("formatless storage image table"));
                }
                image_roots.insert(id);
                let access = d
                    .access
                    .get(&id)
                    .copied()
                    .unwrap_or(StorageAccess::LOAD | StorageAccess::STORE);
                kinds.push((Kind::StorageImage(access), runtime));
            } else if d.images.contains(&base) {
                image_roots.insert(id);
                kinds.push((Kind::Image, runtime));
            } else if Some(base) == d.sampler {
                samplers.insert(rb, id);
                kinds.push((Kind::Sampler, runtime));
            } else {
                return Err(unsupported(format!("descriptor array element %{base}")));
            }
        } else {
            block_ptrs.insert(ptr);
            let legacy = *d
                .blocks
                .get(&base)
                .ok_or_else(|| unsupported("descriptor array must contain interface blocks"))?;
            let kind = if legacy || class == S::StorageBuffer as u32 {
                let mut access = d
                    .access
                    .get(&id)
                    .copied()
                    .unwrap_or(StorageAccess::LOAD | StorageAccess::STORE);
                if let Some(&n) = d.member_count.get(&base) {
                    // A member-only restriction covers the block if every
                    // member carries it, as in HLSL StructuredBuffer<T>.
                    for bit in [StorageAccess::LOAD, StorageAccess::STORE] {
                        if (0..n as u32).all(|i| {
                            d.member_limits
                                .get(&(base, i))
                                .is_some_and(|m| m.contains(bit))
                        }) {
                            access.remove(bit);
                        }
                    }
                }
                Kind::Storage(access)
            } else {
                Kind::Uniform
            };
            kinds.push((kind, runtime));
        }
    }
    if source.is_empty() {
        return Ok(None);
    }
    // A scalar alias (including a co-bound image or sampler) cannot
    // share the per-element ABI. Reject it before any binding remap.
    for &(ptr, id, _) in &d.variables {
        let (Some(&group), Some(&binding)) = (d.sets.get(&id), d.bindings.get(&id)) else {
            continue;
        };
        let rb = ResourceBinding { group, binding };
        if source.contains_key(&rb)
            && !d
                .pointers
                .get(&ptr)
                .is_some_and(|(_, ty)| active_types.contains(ty))
        {
            return Err(unsupported(format!(
                "scalar alias of descriptor array at {rb:?}"
            )));
        }
    }
    // Resolve both a split sampled-image array and independently indexed
    // co-bound image/sampler variables here. Only private binding number
    // allocation is shared with scalar descriptors.
    let mut paired_samplers = Vec::new();
    for (rb, kinds) in &source {
        if kinds.len() > 1
            && !(kinds.len() == 2
                && kinds[0].1 == kinds[1].1
                && matches!(
                    (kinds[0].0, kinds[1].0),
                    (Kind::Image, Kind::Sampler) | (Kind::Sampler, Kind::Image)
                ))
        {
            return Err(unsupported(format!(
                "incompatible aliased descriptor arrays at {rb:?}"
            )));
        }
        if kinds.len() == 2 {
            let sampler = samplers
                .get(rb)
                .ok_or_else(|| invalid("missing array sampler"))?;
            paired_samplers.push((*rb, *sampler));
        }
    }
    if !d.non_uniform.is_empty() && !d.caps.contains(&(C::ShaderNonUniform as u32)) {
        return Err(invalid("NonUniform without ShaderNonUniform"));
    }

    let sampler = if companions.is_empty() {
        None
    } else {
        Some(match d.sampler {
            Some(id) => id,
            None => out.id()?,
        })
    };
    let mut declared = false;
    let mut sampler_arrays = BTreeMap::new();
    let mut sampler_ptrs = BTreeMap::new();
    let mut pairs = BTreeMap::new();
    let mut coupled = BTreeMap::new();
    let mut pointers = BTreeMap::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            // The reader permits pointers to unsized data arrays only in
            // StorageBuffer. The descriptor table is a device pointer even
            // for uniform blocks. Restore the source class and read access
            // after importing the table. Leave all payload types unchanged.
            (Some(Op::TypePointer), [_, id, _, base]) if block_ptrs.contains(id) => {
                out.push(Op::TypePointer, &[*id, S::StorageBuffer as u32, *base])?;
            }
            (Some(Op::Variable), [_, ptr, id, _, rest @ ..]) if block_ptrs.contains(ptr) => {
                if !rest.is_empty() {
                    return Err(unsupported("initialized buffer descriptor array"));
                }
                out.push(Op::Variable, &[*ptr, *id, S::StorageBuffer as u32])?;
            }
            // Metal's default indexing is per invocation (MSL 2.14). Do not
            // introduce a uniform<T> promise, broadcast or switch over samples.
            // Retain original capabilities and decorated IDs in reflection.
            (Some(Op::Capability), [_, cap])
                if matches!(
                    C::from_u32(*cap),
                    Some(
                        C::ShaderNonUniform
                            | C::SampledImageArrayDynamicIndexing
                            | C::StorageImageArrayDynamicIndexing
                            | C::SampledImageArrayNonUniformIndexing
                            | C::UniformBufferArrayNonUniformIndexing
                            | C::StorageBufferArrayNonUniformIndexing
                            | C::StorageImageArrayNonUniformIndexing
                    )
                ) => {}
            (Some(Op::Decorate), [_, _, dec]) if *dec == D::NonUniform as u32 => {}
            (Some(Op::EntryPoint), [_, model, entry, rest @ ..]) if !companions.is_empty() => {
                let mut args = vec![*model, *entry];
                args.extend_from_slice(rest);
                args.extend(
                    rest[string_end(rest)?..]
                        .iter()
                        .filter_map(|id| companions.get(id)),
                );
                out.push(Op::EntryPoint, &args)?;
            }
            (Some(Op::Decorate), [_, var, kind, n])
                if companions.contains_key(var)
                    && matches!(D::from_u32(*kind), Some(D::DescriptorSet | D::Binding)) =>
            {
                out.copy(w);
                out.push(Op::Decorate, &[companions[var], *kind, *n])?;
            }
            (Some(Op::TypeSampler), _) if declared => {}
            (Some(Op::TypeArray | Op::TypeRuntimeArray), [_, id, base, len @ ..])
                if active_types.contains(id) =>
            {
                let mut args = vec![*id, *d.sampled.get(base).unwrap_or(base)];
                args.extend_from_slice(len);
                out.push(op.unwrap(), &args)?;
                if d.sampled.contains_key(base) {
                    let ty = sampler.ok_or_else(|| invalid("missing paired sampler"))?;
                    if !declared {
                        out.push(Op::TypeSampler, &[ty])?;
                        declared = true;
                    }
                    args[0] = out.id()?;
                    args[1] = ty;
                    sampler_arrays.insert(*id, args[0]);
                    out.push(op.unwrap(), &args)?;
                }
            }
            (Some(Op::TypeSampler), _) => {
                declared = true;
                out.copy(w);
            }
            (Some(Op::TypePointer), [_, ptr, HANDLE, base])
                if sampler_arrays.contains_key(base) =>
            {
                out.copy(w);
                let companion = out.id()?;
                out.push(Op::TypePointer, &[companion, HANDLE, sampler_arrays[base]])?;
                sampler_ptrs.insert(*ptr, companion);
            }
            (Some(Op::Variable), [_, ptr, var, HANDLE, rest @ ..])
                if companions.contains_key(var) =>
            {
                if !rest.is_empty() {
                    return Err(unsupported("initialized combined descriptor array"));
                }
                out.copy(w);
                let other = *sampler_ptrs
                    .get(ptr)
                    .ok_or_else(|| invalid("undeclared combined pointer"))?;
                out.push(Op::Variable, &[other, companions[var], HANDLE])?;
            }
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, ptr, id, var, index])
                if companions.contains_key(var) =>
            {
                let &(HANDLE, sampled) = d
                    .pointers
                    .get(ptr)
                    .ok_or_else(|| invalid("missing element pointer"))?
                else {
                    return Err(invalid("wrong combined element storage class"));
                };
                let image = *d
                    .sampled
                    .get(&sampled)
                    .ok_or_else(|| invalid("wrong combined element type"))?;
                let &(var_ty, _, _) = d
                    .variables
                    .iter()
                    .find(|(_, v, _)| v == var)
                    .ok_or_else(|| invalid("missing combined variable"))?;
                if d.arrays[&d.pointers[&var_ty].1].0 != sampled {
                    return Err(invalid("combined element type mismatch"));
                }
                let (ip, sp) = *pointers
                    .get(&sampled)
                    .ok_or_else(|| invalid("missing combined element types"))?;
                let other = out.id()?;
                out.push(op.unwrap(), &[ip, *id, *var, *index])?;
                out.push(op.unwrap(), &[sp, other, companions[var], *index])?;
                pairs.insert(*id, (sampled, image, other));
            }
            (Some(Op::TypePointer), [_, _, HANDLE, sampled])
                if sampler.is_some() && d.sampled.contains_key(sampled) =>
            {
                out.copy(w);
                if !declared {
                    out.push(Op::TypeSampler, &[sampler.unwrap()])?;
                    declared = true;
                }
                let ip = out.id()?;
                let sp = out.id()?;
                out.push(Op::TypePointer, &[ip, HANDLE, d.sampled[sampled]])?;
                out.push(Op::TypePointer, &[sp, HANDLE, sampler.unwrap()])?;
                pointers.insert(*sampled, (ip, sp));
            }
            (Some(Op::Load), [_, ty, id, ptr, flags @ ..]) if pairs.contains_key(ptr) => {
                let (sampled, image, other) = pairs[ptr];
                if *ty != sampled || !(flags.is_empty() || flags == [0]) {
                    return Err(unsupported("combined array load type or memory operands"));
                }
                let a = out.id()?;
                let b = out.id()?;
                out.push(Op::Load, &[image, a, *ptr])?;
                out.push(Op::Load, &[sampler.unwrap(), b, other])?;
                out.push(Op::SampledImage, &[*ty, *id, a, b])?;
                coupled.insert(*id, (*ty, a, b));
            }
            (Some(Op::SampledImage), [_, ty, id, image, samp]) => {
                out.copy(w);
                coupled.insert(*id, (*ty, *image, *samp));
            }
            (Some(Op::CopyObject), [_, ty, id, src]) if d.sampled.contains_key(ty) => {
                let &(original, image, samp) = coupled
                    .get(src)
                    .ok_or_else(|| unsupported("indirect sampled-image copy"))?;
                if *ty != original {
                    return Err(invalid("sampled-image copy type mismatch"));
                }
                out.push(Op::SampledImage, &[*ty, *id, image, samp])?;
                coupled.insert(*id, (*ty, image, samp));
            }
            _ => out.copy(w),
        }
    }
    *words = out.finish();
    values::lower(words, &d, &block_ptrs)?;
    packed::lower(words, &d, &block_ptrs)?;
    let image_helpers = images::lower(words, &image_roots, &d)?;
    Ok(Some(Arrays {
        image_helpers,
        paired_samplers,
        source,
        non_uniform: d.non_uniform,
    }))
}
