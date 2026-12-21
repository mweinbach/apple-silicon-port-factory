//! Resolve logical registers once, before emitting any accesses. In particular
//! the D3D11 graphics root repeats b0, t0 and s0 in several visibility domains.
use super::Error::{Invalid, Unsupported};
use super::{Binding, Error, Key, Location, Resource};
use crate::{
    runtime::DESCRIPTOR_TABLE_ENTRY_SIZE, DescriptorRangeType as Class, ResourceLocation, ResourceType,
    RootDescriptorKind as Kind, RootParameterLayoutKind as Param, RootSignature, ShaderStage,
};

pub(super) fn name((class, register): Key) -> String {
    let prefix = match class {
        Class::Cbv => 'b',
        Class::Srv => 't',
        Class::Uav => 'u',
        Class::Sampler => 's',
    };
    format!("{prefix}{register}")
}

impl Binding {
    pub(super) fn float_image(&self) -> bool {
        use super::Scalar::Float;
        self.class == Class::Srv
            && self.read
            && !self.write
            && !self.comparison
            && matches!(
                self.resource,
                Resource::Texture2D(Float)
                    | Resource::Texture2DArray(Float)
                    | Resource::TextureCube(Float)
            )
    }

    pub(super) fn reflect(&self) -> ResourceLocation {
        let (top_level_offset, size_bytes) = match self.location {
            Location::Table { offset, .. }
            | Location::StaticSampler { offset, .. }
            | Location::RootDescriptor { offset } => (offset, 8),
            Location::Constants { offset, words } => (offset, u64::from(words) * 4),
            Location::Linear { offset } => (offset, DESCRIPTOR_TABLE_ENTRY_SIZE as u64),
        };
        ResourceLocation {
            resource_type: match self.class {
                Class::Cbv => ResourceType::Cbv,
                Class::Srv => ResourceType::Srv,
                Class::Uav => ResourceType::Uav,
                Class::Sampler => ResourceType::Sampler,
            },
            space: 0,
            slot: self.register,
            top_level_offset,
            size_bytes,
            name: name((self.class, self.register)),
        }
    }
}

impl super::ir::Program {
    pub(super) fn link_samples(&self, rows: &mut [Binding]) -> Result<(), Error> {
        use super::{
            ir::Op,
            memory::{Action, Memory, Sample, Target},
        };
        if !rows.iter().any(|b| b.resource == Resource::Sampler && !b.comparison) {
            return Ok(());
        }
        let mut masks = std::collections::BTreeMap::new();
        let steps = self.code.iter().chain(self.phases.iter().flat_map(|ph| ph.code.iter()));
        for i in steps {
            if let Op::Memory(Memory {
                target: Target::Binding(image),
                action: Action::Sample { sampler, mode, .. },
                ..
            }) = &i.op
            {
                if !matches!(mode, Sample::Gather(..) | Sample::Compare { .. } | Sample::GatherCompare { .. }) {
                    *masks.entry(image.1).or_insert(0u16) |= 1u16
                        .checked_shl(sampler.1)
                        .ok_or_else(|| Invalid("DXBC sampler register".into()))?;
                }
            }
        }
        for b in rows.iter_mut().filter(|b| b.float_image()) {
            b.filter_samplers = Some(masks.remove(&b.register).unwrap_or(0));
        }
        if !masks.is_empty() {
            return Err(Invalid("missing DXBC filter image".into()));
        }
        super::check_filter_links(rows)
    }
}

pub(super) fn resolve(
    root: Option<&RootSignature>,
    stage: ShaderStage,
    key: Key,
    resource: Resource,
    linear_index: usize,
) -> Result<Location, Error> {
    let Some(root) = root else {
        // Standalone layout, described entirely by ShaderReflection.resources.
        let offset = linear_index
            .checked_mul(DESCRIPTOR_TABLE_ENTRY_SIZE)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| Invalid("linear layout overflow".into()))?;
        return Ok(Location::Linear { offset });
    };
    let (visibility, deny) = match stage {
        ShaderStage::Vertex => (1, 0x2),
        ShaderStage::Hull => (2, 0x4),
        ShaderStage::Domain => (3, 0x8),
        ShaderStage::Geometry => (4, 0x10),
        ShaderStage::Fragment => (5, 0x20),
        ShaderStage::Compute => (0, 0),
        _ => return Err(Unsupported(format!("root visibility for {stage:?}"))),
    };
    let visible = |v| v == 0 || v == visibility;
    let (class, reg) = key;
    let layout = root.layout();
    if layout.flags & (deny | crate::root_signature::flags::LOCAL_ROOT_SIGNATURE) != 0 {
        return Err(Invalid(format!("root flags {:#x} disallow {stage:?} access", layout.flags)));
    }
    let mut found = None;
    let mut add = |location| {
        if found.replace(location).is_some() {
            return Err(Invalid(format!("ambiguous {stage:?} binding for {}", name(key))));
        }
        Ok(())
    };
    for p in &layout.parameters {
        if !visible(p.visibility) {
            continue;
        }
        let offset = p.offset;
        match &p.kind {
            Param::DescriptorTable { ranges, .. } => {
                for range in ranges {
                    if range.range_type != class || range.register_space != 0 {
                        continue;
                    }
                    let Some(delta) = reg.checked_sub(range.base_shader_register) else { continue };
                    if range.num_descriptors.is_some_and(|n| delta >= n) {
                        continue;
                    }
                    let index = range
                        .descriptor_offset
                        .checked_add(delta)
                        .ok_or_else(|| Invalid(format!("table index overflow for {}", name(key))))?;
                    add(Location::Table { offset, index })?;
                }
            }
            Param::Constants { shader_register, register_space: 0, num_32bit_values: words }
                if class == Class::Cbv && *shader_register == reg =>
            {
                if *words == 0 {
                    return Err(Invalid("empty root constants".into()));
                }
                add(Location::Constants { offset, words: *words })?;
            }
            Param::Descriptor { kind, shader_register, register_space: 0 }
                if *shader_register == reg
                    && matches!(
                        (kind, class),
                        (Kind::Cbv, Class::Cbv) | (Kind::Srv, Class::Srv) | (Kind::Uav, Class::Uav)
                    ) =>
            {
                if !matches!(
                    resource,
                    Resource::ConstantBuffer { .. } | Resource::RawBuffer | Resource::StructuredBuffer { .. }
                ) {
                    return Err(Invalid(format!("{} needs a view descriptor", name(key))));
                }
                add(Location::RootDescriptor { offset })?;
            }
            _ => (),
        }
    }
    if let (Class::Sampler, Some(table)) = (class, layout.static_samplers) {
        for (index, s) in root.desc().static_samplers.iter().enumerate() {
            if visible(s.visibility) && s.register_space == 0 && s.shader_register == reg {
                if s.flags != 0 {
                    return Err(Unsupported(format!("static sampler s{reg} flags {:#x}", s.flags)));
                }
                add(Location::StaticSampler { offset: table.offset, index: index as u32 })?;
            }
        }
    }
    found.ok_or_else(|| Invalid(format!("root has no visible {stage:?} binding for {} in space 0", name(key))))
}
