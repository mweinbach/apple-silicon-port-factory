//! Mirror the discrete namespaces in MVKPipelineLayout and
//! MVKDescriptorSetLayoutBinding::initMetalResourceIndexOffsets. The V1
//! driver independently checks each used slot against its actual layout.

use super::{
    compiler, interface, invalid, unsupported, Failure, ProgramRequest, PushRange, VERTEX,
};
use crate::spirv_metal::{BindingOptions, BindingPlan, MetalSlot, PreparedShader, ResourceAccess};
use naga::{AddressSpace, Handle, ImageClass, ImageDimension, Module, Type, TypeInner};
use std::collections::{BTreeMap, BTreeSet};

type Key = (u32, u32);
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct SlotsForBinding {
    kind: u32,
    buffer: u32,
    texture: u32,
    sampler: u32,
}

pub(super) struct Slots {
    pub arguments: Option<super::arguments::Arguments>,
    entries: BTreeMap<Key, SlotsForBinding>,
    push: Option<PushRange>,
    buffers: u32,
    limit: u32,
}

fn take(next: &mut u32, count: u32, limit: u32) -> Result<u32, Failure> {
    let slot = *next;
    *next = next
        .checked_add(count)
        .filter(|&n| n <= limit)
        .ok_or_else(|| unsupported("descriptor and vertex slots exceed Metal limits"))?;
    Ok(slot)
}

impl Slots {
    pub fn new<M>(request: &ProgramRequest<M>, stage: u32) -> Result<Self, Failure> {
        let mut push = None;
        for p in &request.pushes {
            if p.size == 0 || (p.offset | p.size) % 4 != 0 || p.offset.checked_add(p.size).is_none()
            {
                return Err(invalid("push range extent"));
            }
            if p.stages & stage != 0 && push.replace(*p).is_some() {
                return Err(invalid("multiple push ranges for one stage"));
            }
        }
        let reserved = if stage == VERTEX {
            interface::reserved(
                request
                    .graphics
                    .as_ref()
                    .ok_or_else(|| invalid("missing graphics layout"))?,
            )
        } else {
            0
        };
        let limit = 31u32
            .checked_sub(reserved)
            .ok_or_else(|| unsupported("vertex stream range"))?;
        let arguments = (request.driver.argument_buffers && !request.sets.is_empty())
            .then(|| super::arguments::Arguments::new(&request.sets, limit, push.is_some()))
            .transpose()?;
        let mut buffers = 0;
        let mut textures = 0;
        let mut samplers = 0;
        if push.is_some() {
            take(&mut buffers, 1, limit)?;
        }
        let mut entries = BTreeMap::new();
        for (set, bindings) in request.sets.iter().enumerate() {
            let mut ordered = bindings.clone();
            ordered.sort_unstable_by_key(|b| b.binding);
            if ordered.windows(2).any(|w| w[0].binding == w[1].binding) {
                return Err(invalid("duplicate descriptor binding"));
            }
            for d in ordered {
                if d.stages & stage == 0 || d.count == 0 {
                    continue;
                }
                let mut slots = SlotsForBinding {
                    kind: d.kind,
                    buffer: NONE,
                    texture: NONE,
                    sampler: NONE,
                };
                if arguments.is_some() {
                    // Arguments::new has already allocated and checked all
                    // IDs in each set. No discrete slot is reserved here.
                    entries.insert((set as u32, d.binding), slots);
                    continue;
                }
                let count = d.count;
                match d.kind {
                    0 => slots.sampler = take(&mut samplers, count, 16)?,
                    1 => {
                        slots.texture = take(&mut textures, count, 128)?;
                        slots.sampler = take(&mut samplers, count, 16)?;
                    }
                    2 => slots.texture = take(&mut textures, count, 128)?,
                    // Older GPUs reserve an extra buffer for storage image atomics.
                    // V1 cross-checks the native-texture layout at actual use.
                    3 if request.driver.metadata_version == 1 => {
                        slots.texture = take(&mut textures, count, 128)?
                    }
                    6..=9 => slots.buffer = take(&mut buffers, count, limit)?,
                    kind => return Err(unsupported(format!("descriptor type {kind}"))),
                }
                entries.insert((set as u32, d.binding), slots);
            }
        }
        Ok(Self {
            arguments,
            entries,
            push,
            buffers,
            limit,
        })
    }

    pub fn check_sizes(&self, size: u32) -> Result<(), Failure> {
        // One implicit dynamic-offset index precedes the size index from the top.
        if self.limit.checked_sub(2) != Some(size) || self.buffers > size {
            return Err(unsupported(
                "implicit sizes slot overlaps descriptors or disagrees with MoltenVK",
            ));
        }
        Ok(())
    }

    pub fn driver_rows(&self, used: &[Key]) -> Result<Vec<[u32; 5]>, Failure> {
        let mut rows = Vec::new();
        if self.push.is_some() {
            rows.push([NONE, 0, 0, NONE, NONE]);
        }
        let mut seen = BTreeSet::new();
        for &key in used {
            let s = self
                .entries
                .get(&key)
                .ok_or_else(|| invalid("saved binding outside stage layout"))?;
            if !seen.insert(key) {
                return Err(invalid("duplicate saved binding"));
            }
            rows.push([key.0, key.1, s.buffer, s.texture, s.sampler]);
        }
        if let Some(args) = &self.arguments {
            return args.rows(used, self.push.is_some());
        }
        Ok(rows)
    }

    pub fn assign(&self, shader: &PreparedShader<'_>) -> Result<BindingOptions, Failure> {
        let module = shader.module();
        let uses = shader.info().get_entry_point(0);
        let mut layouts = naga::proc::Layouter::default();
        layouts.update(module.to_ctx()).map_err(compiler)?;
        let mut plan = BindingOptions {
            push_constant_buffer: 0,
            ..Default::default()
        };
        // Tier-2 uses temporary parameters only. Let the writer number
        // the active ones densely, independently of inactive descriptors.
        let discrete = self.arguments.is_none();
        if discrete {
            plan.sizes_buffer = self.limit.saturating_sub(2) as u8;
        }
        let mut seen = BTreeSet::new();
        for (h, var) in module.global_variables.iter() {
            if uses[h].is_empty() {
                continue;
            }
            match var.space {
                AddressSpace::Private | AddressSpace::WorkGroup => continue,
                AddressSpace::Immediate => {
                    block(module, &layouts, var.ty)?;
                    let push = self
                        .push
                        .ok_or_else(|| unsupported("missing stage push range"))?;
                    let TypeInner::Struct { ref members, .. } = module.types[var.ty].inner else {
                        return Err(unsupported("push block type"));
                    };
                    if members.iter().any(|m| m.offset < push.offset)
                        || layouts[var.ty].size > push.offset + push.size
                    {
                        return Err(unsupported("push block outside stage range"));
                    }
                    continue;
                }
                _ => {}
            }
            let rb = var
                .binding
                .ok_or_else(|| invalid("missing resource binding"))?;
            let original = shader.original_binding(rb);
            let key = (original.group, original.binding);
            let s = self
                .entries
                .get(&key)
                .ok_or_else(|| unsupported(format!("missing descriptor {key:?}")))?;
            let combined = shader.is_combined(rb);
            let inner = &module.types[var.ty].inner;
            let sampler_half = combined && matches!(inner, TypeInner::Sampler { .. });
            if !seen.insert((key, sampler_half)) {
                return Err(unsupported(format!("aliased descriptor {key:?}")));
            }
            let target = match (var.space, inner, s.kind) {
                (AddressSpace::Uniform, _, 6 | 8) | (AddressSpace::Storage { .. }, _, 7 | 9) => {
                    block(module, &layouts, var.ty)?;
                    discrete.then(|| MetalSlot::Buffer(s.buffer as u8))
                }
                (AddressSpace::Handle, TypeInner::Sampler { .. }, 0) if !combined => {
                    discrete.then(|| MetalSlot::Sampler(s.sampler as u8))
                }
                (AddressSpace::Handle, TypeInner::Sampler { .. }, 1) if combined => {
                    if discrete {
                        plan.combined_samplers.insert(key, s.sampler as u8);
                    }
                    None
                }
                (AddressSpace::Handle, TypeInner::Image { dim, class, .. }, kind)
                    if *dim != ImageDimension::D1
                        && !uses[h].contains(ResourceAccess::ATOMIC)
                        && match class {
                            ImageClass::Sampled { .. } | ImageClass::Depth { .. } => {
                                kind == if combined { 1 } else { 2 }
                            }
                            ImageClass::Storage { .. } => kind == 3,
                            _ => false,
                        } =>
                {
                    discrete.then(|| MetalSlot::Texture(s.texture as u8))
                }
                _ => {
                    return Err(unsupported(format!(
                        "descriptor {key:?} type {} and shader {inner:?}",
                        s.kind
                    )))
                }
            };
            if let Some(slot) = target {
                plan.slots.insert(key, slot);
            }
        }
        Ok(plan)
    }

    pub fn check_plan(&self, plan: &BindingPlan) -> Result<BTreeSet<Key>, Failure> {
        if plan
            .push_constants
            .is_some_and(|p| p.buffer != 0 || self.push.is_none())
        {
            return Err(compiler("emitted push slot changed"));
        }
        if let Some(size) = plan.sizes_buffer.filter(|_| self.arguments.is_none()) {
            self.check_sizes(size.into())?;
        }
        let mut used = BTreeSet::new();
        for resource in &plan.resources {
            let key = (resource.source.space, resource.source.slot);
            let s = self
                .entries
                .get(&key)
                .ok_or_else(|| compiler("unmapped emitted resource"))?;
            let expected = match resource.slot {
                MetalSlot::Buffer(_) => s.buffer,
                MetalSlot::Texture(_) => s.texture,
                MetalSlot::Sampler(_) => s.sampler,
            };
            if self.arguments.is_none() && expected != u32::from(resource.slot.index()) {
                return Err(compiler(format!(
                    "emitted slot for {key:?} disagrees with MoltenVK"
                )));
            }
            used.insert(key);
        }
        Ok(used)
    }
}

// Naga writes explicit member gaps and tight vec3 members, but ordinary
// MSL arrays advance by the element's natural stride. A padded std140 array
// must be lowered by the importer before this adapter can admit it.
fn block(module: &Module, layouts: &naga::proc::Layouter, ty: Handle<Type>) -> Result<(), Failure> {
    match &module.types[ty].inner {
        TypeInner::Scalar(_)
        | TypeInner::Vector { .. }
        | TypeInner::Matrix { .. }
        | TypeInner::Atomic(_) => Ok(()),
        TypeInner::Struct { members, span } => {
            for (i, m) in members.iter().enumerate() {
                // The writer pads to the explicit offset, then C++ still
                // aligns the field. It selects packed_half3/packed_float3
                // (and integer equivalents) only for a tight three-vector.
                let layout = layouts[m.ty];
                let next = members.get(i + 1).map_or(*span, |v| v.offset);
                let fits = match module.types[m.ty].inner {
                    TypeInner::Vector {
                        size: naga::VectorSize::Tri,
                        scalar,
                    } if matches!(scalar.width, 2 | 4)
                        && next.checked_sub(m.offset) == Some(layout.size) =>
                    {
                        m.offset % u32::from(scalar.width) == 0
                    }
                    _ => {
                        layout.alignment.is_aligned(m.offset)
                            && next
                                .checked_sub(m.offset)
                                .is_some_and(|gap| gap >= layout.to_stride())
                    }
                };
                if !fits {
                    return Err(unsupported(format!(
                        "Metal block member {i} at offset {}",
                        m.offset
                    )));
                }
                block(module, layouts, m.ty)?;
            }
            Ok(())
        }
        TypeInner::Array { base, stride, .. } if layouts[*base].to_stride() == *stride => {
            block(module, layouts, *base)
        }
        inner => Err(unsupported(format!(
            "unverified Metal block layout {inner:?}"
        ))),
    }
}
